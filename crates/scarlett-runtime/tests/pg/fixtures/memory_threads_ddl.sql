CREATE TABLE public.scarlett_memory_run_fences (
    "runId" text NOT NULL,
    generation bigint NOT NULL,
    "ownerId" text NOT NULL,
    "retiredAt" bigint
);
CREATE TABLE public.scarlett_messages (
    id text NOT NULL,
    thread_id text NOT NULL,
    content text NOT NULL,
    role text NOT NULL,
    type text NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "resourceId" text,
    "createdAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE public.scarlett_threads (
    id text NOT NULL,
    "resourceId" text NOT NULL,
    title text NOT NULL,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
ALTER TABLE ONLY public.scarlett_memory_run_fences
    ADD CONSTRAINT scarlett_memory_run_fences_pkey PRIMARY KEY ("runId");
ALTER TABLE ONLY public.scarlett_messages
    ADD CONSTRAINT scarlett_messages_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.scarlett_threads
    ADD CONSTRAINT scarlett_threads_pkey PRIMARY KEY (id);
CREATE INDEX scarlett_messages_thread_id_createdat_idx ON public.scarlett_messages USING btree (thread_id, "createdAt" DESC);
CREATE INDEX scarlett_threads_metadata_gin_idx ON public.scarlett_threads USING gin (metadata jsonb_path_ops);
CREATE INDEX scarlett_threads_resourceid_createdat_idx ON public.scarlett_threads USING btree ("resourceId", "createdAt" DESC);
