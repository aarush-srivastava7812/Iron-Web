ALTER TABLE memory ADD COLUMN revoked_at INTEGER;
DROP VIEW searchable_memory;
CREATE VIEW searchable_memory AS
    SELECT m.* FROM memory m
    LEFT JOIN claim c ON c.workspace=m.workspace AND c.source_id=m.id
    WHERE m.revoked_at IS NULL AND
          (c.source_id IS NULL OR
          (c.valid_from <= unixepoch() AND (c.valid_until IS NULL OR unixepoch() < c.valid_until)));

CREATE TABLE graph_edge (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace TEXT NOT NULL,
    from_entity TEXT NOT NULL,
    relation TEXT NOT NULL,
    to_entity TEXT NOT NULL,
    source_id INTEGER NOT NULL,
    UNIQUE(workspace,id),
    UNIQUE(workspace,from_entity,relation,to_entity,source_id),
    FOREIGN KEY(workspace,source_id) REFERENCES memory(workspace,id),
    FOREIGN KEY(workspace,from_entity) REFERENCES entity(workspace,key),
    FOREIGN KEY(workspace,to_entity) REFERENCES entity(workspace,key)
);
CREATE TABLE saved_path (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace TEXT NOT NULL,
    first_edge INTEGER NOT NULL,
    second_edge INTEGER NOT NULL,
    UNIQUE(workspace,first_edge,second_edge),
    FOREIGN KEY(workspace,first_edge) REFERENCES graph_edge(workspace,id),
    FOREIGN KEY(workspace,second_edge) REFERENCES graph_edge(workspace,id)
);
CREATE TABLE memory_revision (id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);
INSERT INTO memory_revision VALUES(1,0);
CREATE TRIGGER rev_memory_insert AFTER INSERT ON memory BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TRIGGER rev_memory_revoke AFTER UPDATE OF revoked_at ON memory BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TRIGGER rev_claim_close AFTER UPDATE OF valid_until ON claim BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TRIGGER rev_mention AFTER INSERT ON mention BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TRIGGER rev_edge AFTER INSERT ON graph_edge BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TRIGGER rev_path AFTER INSERT ON saved_path BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TRIGGER rev_passage_insert AFTER INSERT ON passage BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TRIGGER rev_passage_delete AFTER DELETE ON passage BEGIN UPDATE memory_revision SET revision=revision+1; END;
CREATE TABLE context_receipt (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace TEXT NOT NULL,
    run TEXT NOT NULL,
    agent TEXT NOT NULL,
    captured_at INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    budget INTEGER NOT NULL,
    tokens INTEGER NOT NULL,
    elapsed_ms INTEGER NOT NULL,
    retrieved TEXT NOT NULL,
    selected TEXT NOT NULL,
    paths TEXT NOT NULL,
    delivered_at INTEGER
);
CREATE INDEX context_scope ON context_receipt(workspace,id);
