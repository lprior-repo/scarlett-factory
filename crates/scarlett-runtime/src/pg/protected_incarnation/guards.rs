use super::PROTECTED_ID_PREFIX;

pub(super) const GRANTS: &str = "scarlett_protected_incarnations";
pub(super) const PREFIX: &str = "scarlett_protected_incarnation_";
pub(super) const CANONICAL: &str = "scarlett_protected_incarnation_canonical";
pub(super) const VALID_SCOPE: &str = "scarlett_protected_incarnation_valid_scope";
pub(super) const THREAD: &str = "scarlett_protected_incarnation_guard";
pub(super) const GRANT: &str = "scarlett_protected_incarnation_grant_guard";
pub(super) const DISABLED: &str = "scarlett_protected_incarnation_00_mint_disabled";
pub(super) const CHILD: &str = "scarlett_protected_incarnation_child_guard";

pub(super) const GRANT_TABLE: &str = r#"CREATE TABLE public.scarlett_protected_incarnations (
    thread_id text COLLATE pg_catalog."C" PRIMARY KEY DEFAULT
        ('__PREFIX__'::text || pg_catalog.gen_random_uuid()::text),
    resource_id text NOT NULL,
    org_id text NOT NULL,
    user_id text NOT NULL,
    profile_revision bigint NOT NULL,
    created_at bigint NOT NULL,
    CONSTRAINT scarlett_protected_incarnations_parent_fkey FOREIGN KEY (thread_id)
        REFERENCES public.scarlett_threads(id) DEFERRABLE INITIALLY DEFERRED,
    CONSTRAINT scarlett_protected_incarnations_id_check
        CHECK (public.scarlett_protected_incarnation_canonical(thread_id)),
    CONSTRAINT scarlett_protected_incarnations_scope_check
        CHECK (public.scarlett_protected_incarnation_valid_scope(resource_id, org_id, user_id, profile_revision))
)"#;

const CANONICAL_BODY: &str = r#"SELECT octet_length($1) = 51 AND $1 COLLATE pg_catalog."C" ~
    '^__PREFIX__[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'"#;
const VALID_SCOPE_BODY: &str = r#"SELECT octet_length($1) BETWEEN 1 AND 256 AND octet_length($2) BETWEEN 1 AND 256
    AND octet_length($3) BETWEEN 1 AND 256 AND $4 > 0"#;

const THREAD_BODY: &str = r#"
DECLARE
    protected_resource text;
    valid_scope boolean;
    grant_origin xid;
    scoped_id text;
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        IF current_setting('transaction_isolation') <> 'read committed'
            OR EXISTS (SELECT 1 FROM public.scarlett_threads WHERE starts_with(id COLLATE pg_catalog."C", '__PREFIX__')) THEN
            RAISE EXCEPTION 'cannot truncate protected threads' USING ERRCODE = 'SQ103';
        END IF;
        RETURN NULL;
    END IF;
    IF TG_OP = 'UPDATE' AND OLD.id COLLATE pg_catalog."C" IS DISTINCT FROM NEW.id COLLATE pg_catalog."C"
        AND (starts_with(OLD.id COLLATE pg_catalog."C", '__PREFIX__') OR starts_with(NEW.id COLLATE pg_catalog."C", '__PREFIX__')) THEN
        RAISE EXCEPTION 'cannot change a protected thread id' USING ERRCODE = 'SQ104';
    END IF;
    scoped_id := CASE WHEN TG_OP = 'INSERT' THEN NEW.id ELSE OLD.id END;
    IF starts_with(scoped_id COLLATE pg_catalog."C", '__PREFIX__') IS NOT TRUE THEN
        RETURN CASE WHEN TG_OP = 'DELETE' THEN OLD ELSE NEW END;
    END IF;
    IF to_regclass('public.scarlett_protected_incarnations') IS NULL THEN
        RAISE EXCEPTION 'protected incarnation schema is missing' USING ERRCODE = 'SQ107';
    END IF;
    SELECT resource_id, public.scarlett_protected_incarnation_valid_scope(resource_id, org_id, user_id, profile_revision), xmin
        INTO protected_resource, valid_scope, grant_origin FROM public.scarlett_protected_incarnations
        WHERE thread_id = scoped_id COLLATE pg_catalog."C";
    IF valid_scope IS NOT TRUE OR NOT public.scarlett_protected_incarnation_canonical(scoped_id) THEN
        RAISE EXCEPTION 'protected thread has no canonical grant' USING ERRCODE = 'SQ105';
    END IF;
    IF TG_OP = 'INSERT' THEN
        IF EXISTS (SELECT 1 FROM public.scarlett_threads WHERE id = scoped_id) THEN
            RAISE EXCEPTION 'protected parent already exists' USING ERRCODE = 'SQ104';
        END IF;
        IF grant_origin IS DISTINCT FROM pg_current_xact_id()::xid THEN
            RAISE EXCEPTION 'protected parent requires a grant from its own transaction' USING ERRCODE = 'SQ105';
        END IF;
        IF NEW."resourceId" COLLATE pg_catalog."C" IS DISTINCT FROM protected_resource COLLATE pg_catalog."C" THEN
            RAISE EXCEPTION 'parent and grant resources differ' USING ERRCODE = 'SQ108';
        END IF;
        IF NEW.title COLLATE pg_catalog."C" IS DISTINCT FROM '' OR NEW.metadata IS NOT NULL THEN
            RAISE EXCEPTION 'protected parent initial fields are fixed' USING ERRCODE = 'SQ104';
        END IF;
        RETURN NEW;
    END IF;
    IF OLD."resourceId" COLLATE pg_catalog."C" IS DISTINCT FROM protected_resource COLLATE pg_catalog."C" THEN
        RAISE EXCEPTION 'parent and grant resources differ' USING ERRCODE = 'SQ108';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'protected thread cannot be deleted' USING ERRCODE = 'SQ103';
    END IF;
    IF (to_jsonb(NEW) - 'updatedAt' - 'updatedAtZ') IS DISTINCT FROM (to_jsonb(OLD) - 'updatedAt' - 'updatedAtZ') THEN
        RAISE EXCEPTION 'protected thread cannot be rewritten' USING ERRCODE = 'SQ104';
    END IF;
    RETURN NEW;
END;"#;

const GRANT_BODY: &str = r#"
BEGIN
    IF TG_OP <> 'INSERT' THEN
        RAISE EXCEPTION 'protected grant is immutable' USING ERRCODE = 'SQ106';
    END IF;
    IF public.scarlett_protected_incarnation_canonical(NEW.thread_id) IS NOT TRUE THEN
        RAISE EXCEPTION 'grant thread id is not canonical' USING ERRCODE = 'SQ105';
    END IF;
    IF EXISTS (SELECT 1 FROM public.scarlett_threads WHERE id = (NEW.thread_id COLLATE pg_catalog."default")) THEN
        RAISE EXCEPTION 'cannot promote an existing parent' USING ERRCODE = 'SQ104';
    END IF;
    RETURN NEW;
END;"#;

const DISABLED_BODY: &str = r#"
BEGIN
    RAISE EXCEPTION 'protected provisioning is unavailable' USING ERRCODE = 'SQ110';
END;"#;

const CHILD_BODY: &str = r#"
DECLARE
    old_thread text;
    new_thread text;
    contains_reserved boolean;
    expression text;
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        expression := CASE WHEN TG_ARGV[0] = 'metadata' THEN '(metadata->>''thread_id'')'
            ELSE quote_ident(TG_ARGV[0]) END;
        EXECUTE format('SELECT EXISTS (SELECT 1 FROM %I.%I WHERE starts_with(%s COLLATE pg_catalog."C", $1))',
            TG_TABLE_SCHEMA, TG_TABLE_NAME, expression) INTO contains_reserved USING '__PREFIX__';
        IF contains_reserved OR current_setting('transaction_isolation') <> 'read committed' THEN
            RAISE EXCEPTION 'protected child writes are disabled' USING ERRCODE = 'SQ109';
        END IF;
        RETURN NULL;
    END IF;
    IF TG_ARGV[0] = 'metadata' THEN
        IF TG_OP <> 'INSERT' THEN old_thread := OLD.metadata->>'thread_id'; END IF;
        IF TG_OP <> 'DELETE' THEN new_thread := NEW.metadata->>'thread_id'; END IF;
    ELSIF TG_ARGV[0] = 'threadId' THEN
        IF TG_OP <> 'INSERT' THEN old_thread := OLD."threadId"; END IF;
        IF TG_OP <> 'DELETE' THEN new_thread := NEW."threadId"; END IF;
    ELSE
        IF TG_OP <> 'INSERT' THEN old_thread := OLD.thread_id; END IF;
        IF TG_OP <> 'DELETE' THEN new_thread := NEW.thread_id; END IF;
    END IF;
    IF starts_with(old_thread COLLATE pg_catalog."C", '__PREFIX__')
        OR starts_with(new_thread COLLATE pg_catalog."C", '__PREFIX__') THEN
        RAISE EXCEPTION 'protected child writes are disabled' USING ERRCODE = 'SQ109';
    END IF;
    RETURN CASE WHEN TG_OP = 'DELETE' THEN OLD ELSE NEW END;
END;"#;

pub(super) struct Function {
    pub(super) name: &'static str,
    pub(super) args: &'static str,
    pub(super) attributes: &'static str,
    pub(super) source: &'static str,
}

impl Function {
    pub(super) fn body(&self) -> String {
        self.source.replace("__PREFIX__", PROTECTED_ID_PREFIX)
    }

    pub(super) fn ddl(&self) -> String {
        format!(
            "CREATE FUNCTION public.{}({}) RETURNS {} SET search_path = pg_catalog, pg_temp AS $guard${}$guard$",
            self.name,
            self.args,
            self.attributes,
            self.body()
        )
    }
}

pub(super) const FUNCTIONS: [Function; 6] = [
    Function {
        name: CANONICAL,
        args: "text",
        attributes: "boolean LANGUAGE sql IMMUTABLE STRICT",
        source: CANONICAL_BODY,
    },
    Function {
        name: VALID_SCOPE,
        args: "text, text, text, bigint",
        attributes: "boolean LANGUAGE sql IMMUTABLE STRICT",
        source: VALID_SCOPE_BODY,
    },
    Function {
        name: THREAD,
        args: "",
        attributes: "trigger LANGUAGE plpgsql VOLATILE",
        source: THREAD_BODY,
    },
    Function {
        name: GRANT,
        args: "",
        attributes: "trigger LANGUAGE plpgsql VOLATILE",
        source: GRANT_BODY,
    },
    Function {
        name: DISABLED,
        args: "",
        attributes: "trigger LANGUAGE plpgsql VOLATILE",
        source: DISABLED_BODY,
    },
    Function {
        name: CHILD,
        args: "",
        attributes: "trigger LANGUAGE plpgsql VOLATILE",
        source: CHILD_BODY,
    },
];

pub(super) struct Trigger {
    pub(super) name: &'static str,
    pub(super) function: &'static str,
    pub(super) event: Event,
    pub(super) arg: Option<&'static str>,
}

pub(super) enum Event {
    Insert,
    Truncate,
    RowWrite,
}

impl Event {
    pub(super) const fn catalog_mask(&self) -> i16 {
        match self {
            Self::Insert => 7,
            Self::Truncate => 34,
            Self::RowWrite => 31,
        }
    }
}

impl Trigger {
    pub(super) const fn child(arg: &'static str) -> [Self; 2] {
        [
            Self {
                name: CHILD,
                function: CHILD,
                event: Event::RowWrite,
                arg: Some(arg),
            },
            Self {
                name: "scarlett_protected_incarnation_child_truncate",
                function: CHILD,
                event: Event::Truncate,
                arg: Some(arg),
            },
        ]
    }

    pub(super) fn ddl(&self, relation: &str) -> String {
        let (event, level) = match self.event {
            Event::Insert => ("INSERT", "ROW"),
            Event::Truncate => ("TRUNCATE", "STATEMENT"),
            Event::RowWrite => ("INSERT OR UPDATE OR DELETE", "ROW"),
        };
        let args = self.arg.map_or_else(String::new, |arg| format!("'{arg}'"));
        format!(
            "CREATE TRIGGER {} BEFORE {event} ON {relation} FOR EACH {level} EXECUTE FUNCTION public.{}({args})",
            self.name, self.function
        )
    }
}

pub(super) const THREAD_TRIGGERS: [Trigger; 2] = [
    Trigger {
        name: "scarlett_protected_incarnation_thread_guard",
        function: THREAD,
        event: Event::RowWrite,
        arg: None,
    },
    Trigger {
        name: "scarlett_protected_incarnation_thread_truncate",
        function: THREAD,
        event: Event::Truncate,
        arg: None,
    },
];
pub(super) const GRANT_TRIGGERS: [Trigger; 3] = [
    Trigger {
        name: "scarlett_protected_incarnation_grant_guard",
        function: GRANT,
        event: Event::RowWrite,
        arg: None,
    },
    Trigger {
        name: "scarlett_protected_incarnation_grant_truncate",
        function: GRANT,
        event: Event::Truncate,
        arg: None,
    },
    Trigger {
        name: DISABLED,
        function: DISABLED,
        event: Event::Insert,
        arg: None,
    },
];
