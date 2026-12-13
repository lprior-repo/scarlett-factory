pub const DETECT_EXTENSION: &str = r##"
        SELECT n.nspname as schema_name, e.extversion as version
        FROM pg_extension e
        JOIN pg_namespace n ON e.extnamespace = n.oid
        WHERE e.extname = 'vector'
        LIMIT 1;
      "##;

pub const CREATE_EXTENSION: &str = r##"CREATE EXTENSION IF NOT EXISTS vector"##;

pub const CREATE_TABLE: &str = r##"
          CREATE TABLE IF NOT EXISTS "@NAME@" (
            id SERIAL PRIMARY KEY,
            vector_id TEXT NOT NULL,
            embedding @VECTOR@(@DIM@),
            metadata JSONB DEFAULT '{}'::jsonb,
            namespace VARCHAR(255) NOT NULL DEFAULT 'default'
          );
        "##;

pub const ADVISORY_LOCK: &str =
    r##"SELECT pg_advisory_xact_lock((1936876916::bigint << 32) | to_regclass($1)::oid::bigint)"##;

pub const NAMESPACE_STATE: &str = r##"SELECT
         EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1)
           AND attname = 'vector_id' AND attnum > 0 AND NOT attisdropped) AS vector_id,
         EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1)
           AND attname = 'namespace' AND attnum > 0 AND NOT attisdropped) AS namespace,
         EXISTS (
           SELECT 1 FROM pg_index i
           WHERE i.indrelid = to_regclass($1)
             AND i.indisunique AND i.indisvalid AND i.indisready AND i.indimmediate
             AND i.indpred IS NULL AND i.indexprs IS NULL AND i.indnkeyatts = 2
             AND (SELECT array_agg(a.attname::text ORDER BY a.attname)
                  FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
                  JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                  WHERE k.position <= i.indnkeyatts) = ARRAY['namespace', 'vector_id']
         ) AS composite_index,
         EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = to_regclass($1)
           AND contype = 'u' AND pg_get_constraintdef(oid) = 'UNIQUE (vector_id)') AS legacy_constraint"##;

pub const HAS_VECTOR_ID: &str = r##"SELECT 1
       FROM pg_attribute
       WHERE attrelid = to_regclass($1)
         AND attname = 'vector_id'
         AND attnum > 0
         AND NOT attisdropped"##;

pub const ADD_NAMESPACE: &str = r##"ALTER TABLE "@NAME@" ADD COLUMN IF NOT EXISTS namespace VARCHAR(255) NOT NULL DEFAULT 'default'"##;

pub const CREATE_NAMESPACE_INDEX: &str =
    r##"CREATE UNIQUE INDEX IF NOT EXISTS "@NSINDEX@" ON "@NAME@" (namespace, vector_id)"##;

pub const LEGACY_CONSTRAINTS: &str = r##"SELECT c.conname
       FROM pg_constraint c
       WHERE c.conrelid = to_regclass($1)
         AND c.contype = 'u'
         AND pg_get_constraintdef(c.oid) = 'UNIQUE (vector_id)'"##;

pub const DESCRIBE_UDT: &str = r##"
        SELECT t.typname AS udt_name
        FROM pg_attribute a
        JOIN pg_type t ON t.oid = a.atttypid
        WHERE a.attrelid = to_regclass($1)
          AND a.attname = 'embedding'
          AND a.attnum > 0
          AND NOT a.attisdropped
          AND t.typname IN ('vector', 'halfvec', 'bit', 'sparsevec')
        LIMIT 1;
      "##;

pub const DESCRIBE_DIM: &str = r##"
                SELECT atttypmod as dimension
                FROM pg_attribute
                WHERE attrelid = $1::regclass
                AND attname = 'embedding';
            "##;

pub const DESCRIBE_INDEX: &str = r##"
            SELECT
                am.amname as index_method,
                pg_get_indexdef(i.indexrelid) as index_def,
                opclass.opcname as operator_class
            FROM pg_index i
            JOIN pg_class c ON i.indexrelid = c.oid
            JOIN pg_am am ON c.relam = am.oid
            JOIN pg_opclass opclass ON i.indclass[0] = opclass.oid
            WHERE c.relname = $1
            AND i.indrelid = to_regclass($2);
            "##;

pub const DROP_VECTOR_INDEX: &str = r##"DROP INDEX IF EXISTS "@NAME@_vector_idx""##;

pub const COUNT: &str = r##"SELECT COUNT(*) FROM "@NAME@""##;

pub const CREATE_IVFFLAT: &str = r##"
          CREATE INDEX IF NOT EXISTS "@NAME@_vector_idx"
          ON "@NAME@"
          USING ivfflat (embedding vector_cosine_ops)
          WITH (lists = @LISTS@);
        "##;
