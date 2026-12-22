WITH attrs AS (
    SELECT a.attname, a.attnum, a.attnotnull, a.attcollation, d.adbin, a.attrelid
    FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
    WHERE a.attrelid = 'public.scarlett_protected_incarnations'::regclass
      AND a.attnum > 0 AND NOT a.attisdropped
), parent_id AS (
    SELECT attnum FROM pg_attribute
    WHERE attrelid = 'public.scarlett_threads'::regclass AND attname = 'id'
), constraints AS (
    SELECT * FROM pg_constraint
    WHERE conrelid = 'public.scarlett_protected_incarnations'::regclass
)
SELECT (SELECT count(*) = 6 AND bool_and(attnotnull) FROM attrs)
   AND EXISTS (
        SELECT 1 FROM attrs WHERE attname = 'thread_id' AND attcollation = 'pg_catalog."C"'::regcollation
          AND pg_get_expr(adbin, attrelid) = format('(%L::text || (gen_random_uuid())::text)', $1::text)
   )
   AND NOT EXISTS (SELECT 1 FROM attrs WHERE attname <> 'thread_id' AND adbin IS NOT NULL)
   AND EXISTS (
        SELECT 1 FROM constraints WHERE conname = 'scarlett_protected_incarnations_pkey'
          AND contype = 'p' AND convalidated AND NOT condeferrable
          AND conkey = ARRAY[(SELECT attnum FROM attrs WHERE attname = 'thread_id')]
   )
   AND EXISTS (
        SELECT 1 FROM constraints WHERE conname = 'scarlett_protected_incarnations_parent_fkey'
          AND contype = 'f' AND convalidated AND condeferrable AND condeferred
          AND conkey = ARRAY[(SELECT attnum FROM attrs WHERE attname = 'thread_id')]
          AND confrelid = 'public.scarlett_threads'::regclass AND confkey = ARRAY[(SELECT attnum FROM parent_id)]
          AND confupdtype = 'a' AND confdeltype = 'a' AND confmatchtype = 's'
          AND (SELECT count(*) = 4 AND bool_and(tgenabled IN ('O', 'A')) FROM pg_trigger WHERE tgconstraint = constraints.oid)
   )
   AND EXISTS (
        SELECT 1 FROM constraints WHERE conname = 'scarlett_protected_incarnations_id_check'
          AND contype = 'c' AND convalidated
          AND pg_get_expr(conbin, conrelid) = 'public.scarlett_protected_incarnation_canonical(thread_id)'
   )
   AND EXISTS (
        SELECT 1 FROM constraints WHERE conname = 'scarlett_protected_incarnations_scope_check'
          AND contype = 'c' AND convalidated
          AND pg_get_expr(conbin, conrelid) = 'public.scarlett_protected_incarnation_valid_scope(resource_id, org_id, user_id, profile_revision)'
   )
