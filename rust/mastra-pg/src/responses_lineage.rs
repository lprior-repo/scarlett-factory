use sqlx::{Connection, PgConnection};
use thiserror::Error;

const SCHEMA: &str = r#"
CREATE OR REPLACE FUNCTION public.mastra_responses_is_anchor(
    message_id text, message_role text, message_content text
) RETURNS boolean
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE body jsonb;
BEGIN
    IF message_role IS DISTINCT FROM 'assistant'
        OR left(message_id, 4) <> 'msg_'
        OR message_id !~ '^msg_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
    THEN
        RETURN false;
    END IF;
    body := message_content::jsonb;
    RETURN body->>'format' = '2'
        AND body#>>'{metadata,mastra,response,store}' = 'true'
        AND body#>'{metadata,mastra,response,messageIds}' = jsonb_build_array(message_id)
        AND body#>>'{metadata,mastra,response,outputItems,0,id}' = message_id;
EXCEPTION WHEN invalid_text_representation THEN
    RETURN false;
END;
$$;

CREATE OR REPLACE FUNCTION public.mastra_responses_parent(message_content text)
RETURNS text
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE body jsonb;
BEGIN
    body := message_content::jsonb;
    RETURN body#>>'{metadata,mastra,response,parentResponseId}';
EXCEPTION WHEN invalid_text_representation THEN
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.mastra_responses_message_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE parent_id text;
BEGIN
    IF TG_OP = 'INSERT' THEN
        PERFORM 1 FROM public.mastra_threads WHERE id = NEW.thread_id FOR UPDATE;
    ELSIF TG_OP = 'UPDATE' THEN
        PERFORM 1 FROM public.mastra_threads
        WHERE id IN (OLD.thread_id, NEW.thread_id)
        ORDER BY id
        FOR UPDATE;
    ELSIF TG_OP = 'DELETE' THEN
        PERFORM 1 FROM public.mastra_threads WHERE id = OLD.thread_id FOR UPDATE;
        IF current_setting('mastra.responses_deleting_thread_id', true) = OLD.thread_id THEN
            RETURN OLD;
        END IF;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF OLD.thread_id IS DISTINCT FROM NEW.thread_id
            AND EXISTS (
                SELECT 1 FROM public.mastra_messages anchor
                WHERE anchor.thread_id = OLD.thread_id
                    AND public.mastra_responses_is_anchor(anchor.id, anchor.role, anchor.content)
                    AND EXISTS (
                        SELECT 1 FROM public.mastra_messages child
                        WHERE child.thread_id = OLD.thread_id AND child.id <> anchor.id
                            AND public.mastra_responses_is_anchor(child.id, child.role, child.content)
                            AND public.mastra_responses_parent(child.content) = anchor.id
                    )
            )
        THEN
            RAISE EXCEPTION 'Message update would separate a stored Responses parent from a child'
                USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_anchor_referenced';
        END IF;
        IF public.mastra_responses_is_anchor(OLD.id, OLD.role, OLD.content)
            OR public.mastra_responses_is_anchor(NEW.id, NEW.role, NEW.content)
        THEN
            RAISE EXCEPTION 'Stored Responses anchors cannot be rewritten or created by updating a message'
                USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_anchor_immutable';
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        IF public.mastra_responses_is_anchor(OLD.id, OLD.role, OLD.content) THEN
            PERFORM 1 FROM public.mastra_threads WHERE id = OLD.thread_id FOR UPDATE;
            IF EXISTS (
                SELECT 1 FROM public.mastra_messages child
                WHERE child.thread_id = OLD.thread_id AND child.id <> OLD.id
                    AND public.mastra_responses_is_anchor(child.id, child.role, child.content)
                    AND public.mastra_responses_parent(child.content) = OLD.id
            ) THEN
                RAISE EXCEPTION 'Stored Responses anchor is referenced by a later response'
                    USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_anchor_referenced';
            END IF;
        END IF;
        RETURN OLD;
    END IF;

    IF public.mastra_responses_is_anchor(NEW.id, NEW.role, NEW.content) THEN
        PERFORM 1 FROM public.mastra_threads
        WHERE id = NEW.thread_id AND "resourceId" IS NOT DISTINCT FROM NEW."resourceId"
        FOR UPDATE;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'Stored Responses anchor requires an existing thread in the same resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_anchor_scope';
        END IF;
        parent_id := public.mastra_responses_parent(NEW.content);
        IF parent_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM public.mastra_messages parent
            WHERE parent.id = parent_id AND parent.thread_id = NEW.thread_id
                AND parent."resourceId" IS NOT DISTINCT FROM NEW."resourceId"
                AND public.mastra_responses_is_anchor(parent.id, parent.role, parent.content)
        ) THEN
            RAISE EXCEPTION 'Stored Responses parent must be an anchor in the same thread and resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_parent_scope';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION public.mastra_responses_truncate_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM public.mastra_messages anchor
        WHERE public.mastra_responses_is_anchor(anchor.id, anchor.role, anchor.content)
    ) THEN
        RAISE EXCEPTION 'Stored Responses anchors cannot be truncated'
            USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_anchor_truncate';
    END IF;
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.mastra_responses_thread_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE previous_deleting_thread text;
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM 1 FROM public.mastra_threads WHERE id = OLD.id FOR UPDATE;
        IF EXISTS (
            SELECT 1 FROM public.mastra_messages anchor
            WHERE anchor.thread_id = OLD.id
                AND public.mastra_responses_is_anchor(anchor.id, anchor.role, anchor.content)
                AND EXISTS (
                    SELECT 1 FROM public.mastra_messages child
                    WHERE child.thread_id = OLD.id AND child.id <> anchor.id
                        AND public.mastra_responses_is_anchor(child.id, child.role, child.content)
                        AND public.mastra_responses_parent(child.content) = anchor.id
                )
        ) THEN
            RAISE EXCEPTION 'Threads containing referenced stored Responses anchors cannot be deleted'
                USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_thread_referenced';
        END IF;
        previous_deleting_thread := current_setting('mastra.responses_deleting_thread_id', true);
        PERFORM set_config('mastra.responses_deleting_thread_id', OLD.id, true);
        DELETE FROM public.mastra_messages WHERE thread_id = OLD.id;
        PERFORM set_config('mastra.responses_deleting_thread_id', COALESCE(previous_deleting_thread, ''), true);
        RETURN OLD;
    END IF;
    IF TG_OP = 'TRUNCATE' THEN
        IF EXISTS (
            SELECT 1 FROM public.mastra_messages anchor
            WHERE public.mastra_responses_is_anchor(anchor.id, anchor.role, anchor.content)
        ) THEN
            RAISE EXCEPTION 'Threads with stored Responses anchors cannot be truncated'
                USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_anchor_truncate';
        END IF;
        RETURN NULL;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF OLD."resourceId" IS DISTINCT FROM NEW."resourceId" AND EXISTS (
            SELECT 1 FROM public.mastra_messages anchor
            WHERE anchor.thread_id = OLD.id
                AND public.mastra_responses_is_anchor(anchor.id, anchor.role, anchor.content)
        ) THEN
            RAISE EXCEPTION 'Threads containing stored Responses anchors cannot change resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_thread_scope_immutable';
        END IF;
        RETURN NEW;
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.mastra_messages anchor
        WHERE anchor.thread_id = OLD.id
            AND public.mastra_responses_is_anchor(anchor.id, anchor.role, anchor.content)
            AND EXISTS (
                SELECT 1 FROM public.mastra_messages child
                WHERE child.thread_id = OLD.id AND child.id <> anchor.id
                    AND public.mastra_responses_is_anchor(child.id, child.role, child.content)
                    AND public.mastra_responses_parent(child.content) = anchor.id
            )
    ) THEN
        RAISE EXCEPTION 'Threads containing referenced stored Responses anchors cannot be deleted'
            USING ERRCODE = 'P0001', CONSTRAINT = 'mastra_responses_thread_referenced';
    END IF;
    RETURN OLD;
END;
$$;

DO $install$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.mastra_messages'::regclass
            AND tgname = 'mastra_responses_message_guard'
            AND tgfoid = 'public.mastra_responses_message_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 31
    ) THEN
        DROP TRIGGER IF EXISTS mastra_responses_message_guard ON public.mastra_messages;
        CREATE TRIGGER mastra_responses_message_guard
            BEFORE INSERT OR UPDATE OR DELETE ON public.mastra_messages
            FOR EACH ROW EXECUTE FUNCTION public.mastra_responses_message_guard();
        ALTER TABLE public.mastra_messages ENABLE ALWAYS TRIGGER mastra_responses_message_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.mastra_threads'::regclass
            AND tgname = 'mastra_responses_thread_transfer_guard'
            AND tgfoid = 'public.mastra_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 19
    ) THEN
        DROP TRIGGER IF EXISTS mastra_responses_thread_transfer_guard ON public.mastra_threads;
        CREATE TRIGGER mastra_responses_thread_transfer_guard
            BEFORE UPDATE OF "resourceId" ON public.mastra_threads
            FOR EACH ROW EXECUTE FUNCTION public.mastra_responses_thread_guard();
        ALTER TABLE public.mastra_threads ENABLE ALWAYS TRIGGER mastra_responses_thread_transfer_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.mastra_threads'::regclass
            AND tgname = 'mastra_responses_thread_delete_guard'
            AND tgfoid = 'public.mastra_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 11
    ) THEN
        DROP TRIGGER IF EXISTS mastra_responses_thread_delete_guard ON public.mastra_threads;
        CREATE TRIGGER mastra_responses_thread_delete_guard
            BEFORE DELETE ON public.mastra_threads
            FOR EACH ROW EXECUTE FUNCTION public.mastra_responses_thread_guard();
        ALTER TABLE public.mastra_threads ENABLE ALWAYS TRIGGER mastra_responses_thread_delete_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.mastra_threads'::regclass
            AND tgname = 'mastra_responses_thread_truncate_guard'
            AND tgfoid = 'public.mastra_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 32
    ) THEN
        DROP TRIGGER IF EXISTS mastra_responses_thread_truncate_guard ON public.mastra_threads;
        CREATE TRIGGER mastra_responses_thread_truncate_guard
            BEFORE TRUNCATE ON public.mastra_threads
            FOR EACH STATEMENT EXECUTE FUNCTION public.mastra_responses_thread_guard();
        ALTER TABLE public.mastra_threads ENABLE ALWAYS TRIGGER mastra_responses_thread_truncate_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.mastra_messages'::regclass
            AND tgname = 'mastra_responses_message_truncate_guard'
            AND tgfoid = 'public.mastra_responses_truncate_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 32
    ) THEN
        DROP TRIGGER IF EXISTS mastra_responses_message_truncate_guard ON public.mastra_messages;
        CREATE TRIGGER mastra_responses_message_truncate_guard
            BEFORE TRUNCATE ON public.mastra_messages
            FOR EACH STATEMENT EXECUTE FUNCTION public.mastra_responses_truncate_guard();
        ALTER TABLE public.mastra_messages ENABLE ALWAYS TRIGGER mastra_responses_message_truncate_guard;
    END IF;

END;
$install$;
"#;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub async fn ensure_schema(connection: &mut PgConnection) -> Result<(), Error> {
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('mastra_responses_lineage_schema', 0))")
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(SCHEMA).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(())
}


