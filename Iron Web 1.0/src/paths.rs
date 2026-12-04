use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::{graph, storage};

pub fn matching(db: &Connection, space: &str, query: &str) -> Result<Option<i64>> {
    let query = crate::retrieval::phrase(query);
    let mut stmt = db.prepare(
        "SELECT p.id,a.from_entity,b.to_entity FROM saved_path p
         JOIN graph_edge a ON a.workspace=p.workspace AND a.id=p.first_edge
         JOIN graph_edge b ON b.workspace=p.workspace AND b.id=p.second_edge
         JOIN searchable_memory x ON x.workspace=p.workspace AND x.id=a.source_id
         JOIN searchable_memory y ON y.workspace=p.workspace AND y.id=b.source_id
         WHERE p.workspace=?1 AND a.to_entity=b.from_entity ORDER BY p.id LIMIT 512",
    )?;
    let mut rows = stmt.query([space])?;
    let mut best = None;
    let mut specificity = 0;
    while let Some(row) = rows.next()? {
        let from = crate::retrieval::phrase(row.get_ref(1)?.as_str()?);
        let to = crate::retrieval::phrase(row.get_ref(2)?.as_str()?);
        let length = from.len() + to.len();
        if length > specificity && query.contains(&from) && query.contains(&to) {
            specificity = length;
            best = Some(row.get(0)?);
        }
    }
    Ok(best)
}

pub fn add_edge(
    db: &mut Connection,
    space: &str,
    source: i64,
    from: &str,
    relation: &str,
    to: &str,
) -> Result<i64> {
    let (from_key, to_key) = (graph::key(from), graph::key(to));
    ensure!(
        !from_key.is_empty()
            && !to_key.is_empty()
            && from_key != to_key
            && !relation.trim().is_empty(),
        "edge requires two distinct entities and a relation"
    );
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    storage::source(&tx, space, source)?;
    for (key, label) in [(&from_key, from), (&to_key, to)] {
        tx.execute(
            "INSERT INTO entity VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
            params![space, key, label.trim()],
        )?;
    }
    tx.execute("INSERT INTO graph_edge(workspace,source_id,from_entity,relation,to_entity) VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",params![space,source,from_key,relation.trim(),to_key])?;
    let id = tx.query_row("SELECT id FROM graph_edge WHERE workspace=?1 AND source_id=?2 AND from_entity=?3 AND relation=?4 AND to_entity=?5",params![space,source,from_key,relation.trim(),to_key],|row| row.get(0))?;
    tx.commit()?;
    Ok(id)
}

pub fn save(db: &mut Connection, space: &str, first: i64, second: i64) -> Result<i64> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed = tx.execute(
        "INSERT INTO saved_path(workspace,first_edge,second_edge)
         SELECT a.workspace,a.id,b.id FROM graph_edge a JOIN graph_edge b
           ON b.workspace=a.workspace AND a.to_entity=b.from_entity
         JOIN searchable_memory x ON x.workspace=a.workspace AND x.id=a.source_id
         JOIN searchable_memory y ON y.workspace=b.workspace AND y.id=b.source_id
         WHERE a.workspace=?1 AND a.id=?2 AND b.id=?3 AND a.from_entity<>b.to_entity
         ON CONFLICT DO NOTHING",
        params![space, first, second],
    )?;
    let id = tx
        .query_row(
            "SELECT id FROM saved_path WHERE workspace=?1 AND first_edge=?2 AND second_edge=?3",
            params![space, first, second],
            |row| row.get(0),
        )
        .optional()?
        .context("expected two adjacent, eligible edges in this scope")?;
    if changed == 0 {
        evidence(&tx, space, id)?;
    }
    tx.commit()?;
    Ok(id)
}

pub fn evidence(db: &Connection, space: &str, id: i64) -> Result<[(i64, i64); 2]> {
    db.query_row(
        "SELECT a.id,a.source_id,b.id,b.source_id FROM saved_path p
         JOIN graph_edge a ON a.workspace=p.workspace AND a.id=p.first_edge
         JOIN graph_edge b ON b.workspace=p.workspace AND b.id=p.second_edge
         JOIN searchable_memory x ON x.workspace=p.workspace AND x.id=a.source_id
         JOIN searchable_memory y ON y.workspace=p.workspace AND y.id=b.source_id
         WHERE p.workspace=?1 AND p.id=?2 AND a.to_entity=b.from_entity",
        params![space, id],
        |row| Ok([(row.get(0)?, row.get(1)?), (row.get(2)?, row.get(3)?)]),
    )
    .optional()?
    .context("saved path is missing or one of its sources is no longer eligible")
}

pub fn revoke_source(db: &mut Connection, space: &str, id: i64) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory WHERE workspace=?1 AND id=?2)",
        params![space, id],
        |r| r.get(0),
    )?;
    ensure!(found, "source not found in this workspace");
    tx.execute("UPDATE memory SET revoked_at=unixepoch(),source_text='' WHERE workspace=?1 AND id=?2 AND revoked_at IS NULL",params![space,id])?;
    tx.execute("UPDATE claim SET value='',valid_until=coalesce(valid_until,unixepoch()),closed_at=coalesce(closed_at,unixepoch()) WHERE workspace=?1 AND source_id=?2",params![space,id])?;
    tx.execute("DELETE FROM passage WHERE source_id=?1", [id])?;
    tx.execute(
        "DELETE FROM mention WHERE workspace=?1 AND source_id=?2",
        params![space, id],
    )?;
    tx.commit()?;
    Ok(())
}
