CREATE UNIQUE INDEX memory_workspace_id ON memory(workspace,id);

CREATE TABLE claim (
    workspace TEXT NOT NULL,
    source_id INTEGER NOT NULL,
    subject TEXT NOT NULL,
    subject_key TEXT NOT NULL,
    field TEXT NOT NULL,
    field_key TEXT NOT NULL,
    value TEXT NOT NULL,
    valid_from INTEGER NOT NULL,
    valid_until INTEGER,
    closed_at INTEGER,
    supersedes INTEGER,
    PRIMARY KEY(workspace,source_id),
    FOREIGN KEY(workspace,source_id) REFERENCES memory(workspace,id) ON DELETE CASCADE,
    FOREIGN KEY(workspace,supersedes) REFERENCES claim(workspace,source_id) ON DELETE RESTRICT,
    CHECK (valid_until IS NULL OR valid_until >= valid_from),
    CHECK ((valid_until IS NULL) = (closed_at IS NULL))
);
CREATE UNIQUE INDEX claim_head ON claim(workspace,subject_key,field_key) WHERE valid_until IS NULL;
CREATE INDEX claim_history ON claim(workspace,subject_key,field_key,valid_from,source_id);

CREATE TABLE entity (
    workspace TEXT NOT NULL,
    key TEXT NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY(workspace,key)
);
CREATE TABLE mention (
    workspace TEXT NOT NULL,
    source_id INTEGER NOT NULL,
    entity_key TEXT NOT NULL,
    PRIMARY KEY(workspace,source_id,entity_key),
    FOREIGN KEY(workspace,source_id) REFERENCES memory(workspace,id) ON DELETE CASCADE,
    FOREIGN KEY(workspace,entity_key) REFERENCES entity(workspace,key) ON DELETE CASCADE
);
CREATE INDEX mention_entity ON mention(workspace,entity_key,source_id);

CREATE VIEW searchable_memory AS
    SELECT m.* FROM memory m
    LEFT JOIN claim c ON c.workspace=m.workspace AND c.source_id=m.id
    WHERE c.source_id IS NULL OR
          (c.valid_from <= unixepoch() AND (c.valid_until IS NULL OR unixepoch() < c.valid_until));
