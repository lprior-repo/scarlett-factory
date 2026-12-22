CREATE OR REPLACE FUNCTION public.scarlett_responses_is_anchor(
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
        AND body#>>'{metadata,scarlett,response,store}' = 'true'
        AND body#>'{metadata,scarlett,response,messageIds}' = jsonb_build_array(message_id)
        AND body#>>'{metadata,scarlett,response,outputItems,0,id}' = message_id;
EXCEPTION WHEN invalid_text_representation THEN
    RETURN false;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_parent(message_content text)
RETURNS text
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE body jsonb;
BEGIN
    body := message_content::jsonb;
    RETURN body#>>'{metadata,scarlett,response,parentResponseId}';
EXCEPTION WHEN invalid_text_representation THEN
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_message_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE parent_id text;
BEGIN
    IF TG_OP IN ('INSERT', 'UPDATE') THEN
        PERFORM 1 FROM public.scarlett_threads WHERE id = NEW.thread_id FOR UPDATE;
    ELSIF TG_OP = 'DELETE' THEN
        PERFORM 1 FROM public.scarlett_threads WHERE id = OLD.thread_id FOR UPDATE;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF public.scarlett_responses_is_anchor(OLD.id, OLD.role, OLD.content)
            OR public.scarlett_responses_is_anchor(NEW.id, NEW.role, NEW.content)
        THEN
            RAISE EXCEPTION 'Stored Responses anchors cannot be rewritten or created by updating a message'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_immutable';
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        IF public.scarlett_responses_is_anchor(OLD.id, OLD.role, OLD.content) THEN
            PERFORM 1 FROM public.scarlett_threads WHERE id = OLD.thread_id FOR UPDATE;
            IF EXISTS (
                SELECT 1 FROM public.scarlett_messages child
                WHERE child.thread_id = OLD.thread_id AND child.id <> OLD.id
                    AND public.scarlett_responses_is_anchor(child.id, child.role, child.content)
                    AND public.scarlett_responses_parent(child.content) = OLD.id
            ) THEN
                RAISE EXCEPTION 'Stored Responses anchor is referenced by a later response'
                    USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_referenced';
            END IF;
        END IF;
        RETURN OLD;
    END IF;

    IF public.scarlett_responses_is_anchor(NEW.id, NEW.role, NEW.content) THEN
        PERFORM 1 FROM public.scarlett_threads
        WHERE id = NEW.thread_id AND "resourceId" IS NOT DISTINCT FROM NEW."resourceId"
        FOR UPDATE;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'Stored Responses anchor requires an existing thread in the same resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_scope';
        END IF;
        parent_id := public.scarlett_responses_parent(NEW.content);
        IF parent_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM public.scarlett_messages parent
            WHERE parent.id = parent_id AND parent.thread_id = NEW.thread_id
                AND parent."resourceId" IS NOT DISTINCT FROM NEW."resourceId"
                AND public.scarlett_responses_is_anchor(parent.id, parent.role, parent.content)
        ) THEN
            RAISE EXCEPTION 'Stored Responses parent must be an anchor in the same thread and resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_parent_scope';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_truncate_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM public.scarlett_messages anchor
        WHERE public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
    ) THEN
        RAISE EXCEPTION 'Stored Responses anchors cannot be truncated'
            USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_truncate';
    END IF;
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_thread_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM 1 FROM public.scarlett_threads WHERE id = OLD.id FOR UPDATE;
        IF EXISTS (
            SELECT 1 FROM public.scarlett_messages anchor
            WHERE anchor.thread_id = OLD.id
                AND public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
        ) THEN
            RAISE EXCEPTION 'Threads containing stored Responses anchors cannot be deleted'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_thread_referenced';
        END IF;
        RETURN OLD;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF OLD."resourceId" IS DISTINCT FROM NEW."resourceId" AND EXISTS (
            SELECT 1 FROM public.scarlett_messages anchor
            WHERE anchor.thread_id = OLD.id
                AND public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
        ) THEN
            RAISE EXCEPTION 'Threads containing stored Responses anchors cannot change resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_thread_scope_immutable';
        END IF;
        RETURN NEW;
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.scarlett_messages anchor
        WHERE anchor.thread_id = OLD.id
            AND public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
            AND EXISTS (
                SELECT 1 FROM public.scarlett_messages child
                WHERE child.thread_id = OLD.id AND child.id <> anchor.id
                    AND public.scarlett_responses_is_anchor(child.id, child.role, child.content)
                    AND public.scarlett_responses_parent(child.content) = anchor.id
            )
    ) THEN
        RAISE EXCEPTION 'Threads containing referenced stored Responses anchors cannot be deleted'
            USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_thread_referenced';
    END IF;
    RETURN OLD;
END;
$$;

DO $install$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_messages'::regclass
            AND tgname = 'scarlett_responses_message_guard'
            AND tgfoid = 'public.scarlett_responses_message_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 31
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_message_guard ON public.scarlett_messages;
        CREATE TRIGGER scarlett_responses_message_guard
            BEFORE INSERT OR UPDATE OR DELETE ON public.scarlett_messages
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_responses_message_guard();
        ALTER TABLE public.scarlett_messages ENABLE ALWAYS TRIGGER scarlett_responses_message_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_threads'::regclass
            AND tgname = 'scarlett_responses_thread_transfer_guard'
            AND tgfoid = 'public.scarlett_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 19
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_thread_transfer_guard ON public.scarlett_threads;
        CREATE TRIGGER scarlett_responses_thread_transfer_guard
            BEFORE UPDATE OF "resourceId" ON public.scarlett_threads
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_responses_thread_guard();
        ALTER TABLE public.scarlett_threads ENABLE ALWAYS TRIGGER scarlett_responses_thread_transfer_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_threads'::regclass
            AND tgname = 'scarlett_responses_thread_delete_guard'
            AND tgfoid = 'public.scarlett_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 11
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_thread_delete_guard ON public.scarlett_threads;
        CREATE TRIGGER scarlett_responses_thread_delete_guard
            BEFORE DELETE ON public.scarlett_threads
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_responses_thread_guard();
        ALTER TABLE public.scarlett_threads ENABLE ALWAYS TRIGGER scarlett_responses_thread_delete_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_threads'::regclass
            AND tgname = 'scarlett_responses_thread_truncate_guard'
            AND tgfoid = 'public.scarlett_responses_truncate_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 34
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_thread_truncate_guard ON public.scarlett_threads;
        CREATE TRIGGER scarlett_responses_thread_truncate_guard
            BEFORE TRUNCATE ON public.scarlett_threads
            FOR EACH STATEMENT EXECUTE FUNCTION public.scarlett_responses_truncate_guard();
        ALTER TABLE public.scarlett_threads ENABLE ALWAYS TRIGGER scarlett_responses_thread_truncate_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_messages'::regclass
            AND tgname = 'scarlett_responses_message_truncate_guard'
            AND tgfoid = 'public.scarlett_responses_truncate_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 34
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_message_truncate_guard ON public.scarlett_messages;
        CREATE TRIGGER scarlett_responses_message_truncate_guard
            BEFORE TRUNCATE ON public.scarlett_messages
            FOR EACH STATEMENT EXECUTE FUNCTION public.scarlett_responses_truncate_guard();
        ALTER TABLE public.scarlett_messages ENABLE ALWAYS TRIGGER scarlett_responses_message_truncate_guard;
    END IF;

END;
$install$;
