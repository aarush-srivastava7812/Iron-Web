use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;

use crate::embedding::DIM;

pub const KINDS: &[&str] = &[
    "fact",
    "preference",
    "instruction",
    "rule",
    "episode",
    "procedure",
];

pub struct Source {
    pub id: i64,
    pub kind: String,
    pub text: String,
    pub recorded_at: Option<i64>,
}

pub fn open(path: &Path) -> Result<Connection> {
    let mut db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.pragma_update(None, "foreign_keys", true)?;
    let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(version <= 3, "unsupported memory schema version {version}");
    if version < 3 {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        match version {
            0 => {
                let legacy = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='memory')",
                    [],
                    |r| r.get::<_, bool>(0),
                )?;
                if legacy {
                    tx.execute_batch(
                        "ALTER TABLE memory RENAME TO memory_legacy;
                                      DROP INDEX IF EXISTS memory_workspace;",
                    )?;
                }
                tx.execute_batch(include_str!("schema.sql"))
                    .context("creating SQLite schema with FTS5")?;
                if legacy {
                    // The old schema did not record model identity or source timestamps.
                    tx.execute_batch(
                        "INSERT INTO memory(id,workspace,kind,source_text)
                         SELECT id,workspace,kind,source_text FROM memory_legacy;
                         INSERT INTO passage(source_id,byte_start,byte_end,body)
                         SELECT id,0,length(CAST(source_text AS BLOB)),source_text FROM memory_legacy
                         WHERE length(CAST(source_text AS BLOB)) > 0;
                         DROP TABLE memory_legacy;",
                    )?;
                }
            }
            1 | 2 | 3 => {}
            _ => anyhow::bail!("unsupported memory schema version {version}"),
        }
        if version < 2 {
            tx.execute_batch(include_str!("graph.sql"))
                .context("creating scoped claim and graph tables")?;
        }
        if version < 3 {
            tx.execute_batch(include_str!("context.sql"))?;
            tx.pragma_update(None, "user_version", 3)?;
        }
        tx.commit()?;
    }
    Ok(db)
}

pub type EmbeddedPassage = (std::ops::Range<usize>, Vec<f32>);

pub fn event_source(
    db: &Connection,
    workspace: &str,
    event: &str,
    kind: &str,
    text: &str,
) -> Result<Option<i64>> {
    let record = db
        .query_row(
            "SELECT id,kind,source_text FROM memory WHERE workspace=?1 AND event_id=?2",
            params![workspace, event],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((id, stored_kind, stored_text)) = record {
        ensure!(
            stored_kind == kind && stored_text == text,
            "event ID is already used for different content"
        );
        Ok(Some(id))
    } else {
        Ok(None)
    }
}

pub fn save(
    db: &mut Connection,
    workspace: &str,
    kind: &str,
    text: &str,
    event: Option<&str>,
    profile: &str,
    passages: &[EmbeddedPassage],
) -> Result<i64> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(event) = event {
        if let Some(id) = event_source(&tx, workspace, event, kind, text)? {
            return Ok(id);
        }
    }
    let id = save_source(&tx, workspace, kind, text, event, profile, passages)?;
    tx.commit()?;
    Ok(id)
}

pub(crate) fn save_source(
    tx: &rusqlite::Transaction<'_>,
    workspace: &str,
    kind: &str,
    text: &str,
    event: Option<&str>,
    profile: &str,
    passages: &[EmbeddedPassage],
) -> Result<i64> {
    tx.execute(
        "INSERT INTO memory(workspace,kind,source_text,recorded_at,event_id)
         VALUES(?1,?2,?3,unixepoch(),?4)",
        params![workspace, kind, text, event],
    )?;
    let id = tx.last_insert_rowid();
    write_passages(tx, id, text, profile, passages)?;
    Ok(id)
}

fn write_passages(
    db: &Connection,
    id: i64,
    text: &str,
    profile: &str,
    passages: &[EmbeddedPassage],
) -> Result<()> {
    ensure!(!passages.is_empty(), "source has no passages");
    let mut insert = db.prepare(
        "INSERT INTO passage(source_id,byte_start,byte_end,body,profile,embedding)
         VALUES(?1,?2,?3,?4,?5,?6)",
    )?;
    for (range, vector) in passages {
        let body = text.get(range.clone()).context("invalid passage range")?;
        ensure!(vector.len() == DIM, "invalid embedding dimensions");
        let bytes: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
        insert.execute(params![id, range.start, range.end, body, profile, bytes])?;
    }
    Ok(())
}

pub fn source(db: &Connection, workspace: &str, id: i64) -> Result<Source> {
    Ok(db
        .query_row(
            "SELECT id,kind,source_text,recorded_at FROM memory WHERE workspace=?1 AND id=?2 AND revoked_at IS NULL",
            params![workspace, id],
            |r| {
                Ok(Source {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    text: r.get(2)?,
                    recorded_at: r.get(3)?,
                })
            },
        )
        .optional()?
        .context("source not found in this workspace")?)
}

pub fn next_reindex(db: &Connection, workspace: &str, profile: &str) -> Result<Option<Source>> {
    Ok(db
        .query_row(
            "SELECT m.id,m.kind,m.source_text,m.recorded_at FROM memory m
         WHERE m.workspace=?1 AND EXISTS (
             SELECT 1 FROM passage p WHERE p.source_id=m.id AND p.profile IS NOT ?2
         ) ORDER BY m.id LIMIT 1",
            params![workspace, profile],
            |r| {
                Ok(Source {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    text: r.get(2)?,
                    recorded_at: r.get(3)?,
                })
            },
        )
        .optional()?)
}

pub fn replace_passages(
    db: &mut Connection,
    source: &Source,
    profile: &str,
    passages: &[EmbeddedPassage],
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM passage WHERE source_id=?1", [source.id])?;
    write_passages(&tx, source.id, &source.text, profile, passages)?;
    tx.commit()?;
    Ok(())
}
