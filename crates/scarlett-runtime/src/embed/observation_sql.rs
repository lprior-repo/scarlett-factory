pub const CREATE_TABLE: &str = r##"
          CREATE TABLE IF NOT EXISTS "@NAME@" (
            id SERIAL PRIMARY KEY,
            vector_id TEXT NOT NULL,
            embedding @VECTOR@(@DIM@),
            metadata JSONB DEFAULT '{}'::jsonb,
            namespace VARCHAR(255) NOT NULL DEFAULT 'default'
          );
        "##;

pub const ADD_NAMESPACE: &str = r##"ALTER TABLE "@NAME@" ADD COLUMN IF NOT EXISTS namespace VARCHAR(255) NOT NULL DEFAULT 'default'"##;

pub const CREATE_NAMESPACE_INDEX: &str =
    r##"CREATE UNIQUE INDEX IF NOT EXISTS "@NSINDEX@" ON "@NAME@" (namespace, vector_id)"##;

pub const COUNT: &str = r##"SELECT COUNT(*) FROM "@NAME@""##;

pub const CREATE_IVFFLAT: &str = r##"
          CREATE INDEX IF NOT EXISTS "@NAME@_vector_idx"
          ON "@NAME@"
          USING ivfflat (embedding vector_cosine_ops)
          WITH (lists = @LISTS@);
        "##;
