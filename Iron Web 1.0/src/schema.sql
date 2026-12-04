CREATE TABLE memory (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace TEXT NOT NULL,
    kind TEXT NOT NULL,
    source_text TEXT NOT NULL,
    recorded_at INTEGER,
    event_id TEXT,
    UNIQUE(workspace, event_id)
);
CREATE INDEX memory_workspace ON memory(workspace, id);

CREATE TABLE passage (
    id INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES memory(id) ON DELETE CASCADE,
    byte_start INTEGER NOT NULL CHECK (byte_start >= 0),
    byte_end INTEGER NOT NULL CHECK (byte_end > byte_start),
    body TEXT NOT NULL,
    profile TEXT,
    embedding BLOB,
    UNIQUE(source_id, byte_start),
    CHECK (
        (profile IS NULL AND embedding IS NULL)
        OR (profile IS NOT NULL AND embedding IS NOT NULL AND length(embedding) = 1536)
    )
);
CREATE VIRTUAL TABLE passage_fts USING fts5(body, content='passage', content_rowid='id');
CREATE TRIGGER passage_fts_insert AFTER INSERT ON passage BEGIN
    INSERT INTO passage_fts(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER passage_fts_delete AFTER DELETE ON passage BEGIN
    INSERT INTO passage_fts(passage_fts, rowid, body) VALUES ('delete', old.id, old.body);
END;
