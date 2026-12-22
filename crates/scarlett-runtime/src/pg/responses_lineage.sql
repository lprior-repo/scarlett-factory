CREATE TABLE public.scarlett_responses (
    response_id text PRIMARY KEY REFERENCES public.scarlett_messages(id) ON DELETE CASCADE,
    conversation_id text NOT NULL REFERENCES public.scarlett_threads(id) ON DELETE CASCADE,
    agent_id text NOT NULL,
    incarnation bigint GENERATED ALWAYS AS IDENTITY,
    previous_response_id text,
    previous_incarnation bigint,
    member_count integer NOT NULL CHECK (member_count > 0),
    CHECK ((previous_response_id IS NULL) = (previous_incarnation IS NULL)),
    CHECK (previous_response_id <> response_id)
);

CREATE INDEX scarlett_responses_conversation_idx ON public.scarlett_responses(conversation_id);

CREATE TABLE public.scarlett_response_members (
    message_id text PRIMARY KEY REFERENCES public.scarlett_messages(id) ON DELETE CASCADE,
    response_id text NOT NULL REFERENCES public.scarlett_responses(response_id) ON DELETE CASCADE,
    ordinal integer NOT NULL CHECK (ordinal > 0),
    role text NOT NULL CHECK (role IN ('assistant', 'user')),
    content text NOT NULL,
    UNIQUE (response_id, ordinal)
);

CREATE FUNCTION public.scarlett_retire_response_membership() RETURNS trigger
LANGUAGE plpgsql SET search_path TO pg_catalog AS $$
BEGIN
    IF NEW.id IS DISTINCT FROM OLD.id
        OR NEW.thread_id IS DISTINCT FROM OLD.thread_id
        OR NEW.role IS DISTINCT FROM OLD.role
        OR (NEW."resourceId" IS DISTINCT FROM OLD."resourceId" AND EXISTS (
            SELECT 1 FROM public.scarlett_response_members m
            JOIN public.scarlett_responses r USING (response_id)
            JOIN public.scarlett_threads t ON t.id = r.conversation_id
            WHERE m.message_id = OLD.id AND t."resourceId" IS DISTINCT FROM NEW."resourceId"
        )) THEN
        DELETE FROM public.scarlett_responses WHERE response_id = OLD.id;
        DELETE FROM public.scarlett_response_members WHERE message_id = OLD.id;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER scarlett_retire_response_membership
    BEFORE UPDATE OF id, thread_id, role, "resourceId" ON public.scarlett_messages
    FOR EACH ROW EXECUTE FUNCTION public.scarlett_retire_response_membership();
