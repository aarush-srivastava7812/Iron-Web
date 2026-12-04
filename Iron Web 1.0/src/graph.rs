use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};

use crate::storage::{self, EmbeddedPassage};

pub const CLAIM_KINDS: &[&str] = &["preference", "fact", "instruction", "rule"];

pub struct Claim {
    pub id: i64,
    pub kind: String,
    pub subject: String,
    pub field: String,
    pub value: String,
    pub recorded_at: i64,
    pub valid_from: i64,
    pub valid_until: Option<i64>,
    pub closed_at: Option<i64>,
    pub supersedes: Option<i64>,
}

pub struct Statement<'a> {
    pub kind: &'a str,
    pub subject: &'a str,
    pub field: &'a str,
    pub value: &'a str,
    pub effective_at: Option<i64>,
    pub supersedes: Option<i64>,
}

pub(crate) fn key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl Statement<'_> {
    pub fn source_text(&self) -> Result<String> {
        ensure!(CLAIM_KINDS.contains(&self.kind), "invalid claim kind");
        ensure!(
            !self.subject.trim().is_empty()
                && !self.field.trim().is_empty()
                && !self.value.trim().is_empty(),
            "claim subject, field, and value are required"
        );
        Ok(format!(
            "{} {}: {}",
            self.subject.trim(),
            self.field.trim(),
            self.value.trim()
        ))
    }
}

fn map_claim(r: &Row<'_>) -> rusqlite::Result<Claim> {
    Ok(Claim {
        id: r.get(0)?,
        kind: r.get(1)?,
        subject: r.get(2)?,
        field: r.get(3)?,
        value: r.get(4)?,
        recorded_at: r.get(5)?,
        valid_from: r.get(6)?,
        valid_until: r.get(7)?,
        closed_at: r.get(8)?,
        supersedes: r.get(9)?,
    })
}

const CLAIMS: &str = "SELECT c.source_id,m.kind,c.subject,c.field,c.value,m.recorded_at,
            c.valid_from,c.valid_until,c.closed_at,c.supersedes
     FROM claim c JOIN memory m ON m.workspace=c.workspace AND m.id=c.source_id";

pub fn by_id(db: &Connection, workspace: &str, id: i64) -> Result<Claim> {
    let sql = format!("{CLAIMS} WHERE c.workspace=?1 AND c.source_id=?2 AND m.revoked_at IS NULL");
    db.query_row(&sql, params![workspace, id], map_claim)
        .optional()?
        .context("claim not found in this workspace")
}

pub fn record(
    db: &mut Connection,
    workspace: &str,
    statement: &Statement<'_>,
    profile: &str,
    passages: &[EmbeddedPassage],
) -> Result<i64> {
    let text = statement.source_text()?;
    ensure!(!workspace.trim().is_empty(), "empty workspace");
    let subject_key = key(statement.subject);
    let field_key = key(statement.field);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now: i64 = tx.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
    let effective = statement.effective_at.unwrap_or(now);
    ensure!(
        (0..=now).contains(&effective),
        "effective time must be between the Unix epoch and now"
    );
    if let Some(previous) = statement.supersedes {
        let updated = tx.execute(
            "UPDATE claim SET valid_until=?1,closed_at=?2
             WHERE workspace=?3 AND source_id=?4 AND subject_key=?5 AND field_key=?6
             AND valid_until IS NULL AND valid_from<=?1
             AND EXISTS (SELECT 1 FROM memory WHERE id=?4 AND kind=?7)",
            params![
                effective,
                now,
                workspace,
                previous,
                subject_key,
                field_key,
                statement.kind
            ],
        )?;
        ensure!(updated == 1, "correction requires the current claim in this scope and an effective time on or after its start");
    } else {
        let latest: Option<Option<i64>> = tx.query_row(
            "SELECT valid_until FROM claim WHERE workspace=?1 AND subject_key=?2 AND field_key=?3
             ORDER BY valid_from DESC,source_id DESC LIMIT 1",
            params![workspace,subject_key,field_key], |r| r.get(0),
        ).optional()?;
        if let Some(end) = latest {
            let end =
                end.context("this field already has a claim; use correct with its current ID")?;
            ensure!(end <= effective, "new claim would overlap existing history");
        }
    }
    let id = storage::save_source(
        &tx,
        workspace,
        statement.kind,
        &text,
        None,
        profile,
        passages,
    )?;
    tx.execute(
        "INSERT INTO claim(workspace,source_id,subject,subject_key,field,field_key,value,valid_from,supersedes)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![workspace,id,statement.subject.trim(),subject_key,statement.field.trim(),field_key,statement.value.trim(),effective,statement.supersedes],
    )?;
    link(&tx, workspace, id, statement.subject)?;
    tx.commit()?;
    Ok(id)
}

pub fn recall(
    db: &Connection,
    workspace: &str,
    subject: &str,
    field: &str,
    at: Option<i64>,
) -> Result<Option<Claim>> {
    let sql = format!(
        "{CLAIMS} WHERE c.workspace=?1 AND c.subject_key=?2 AND c.field_key=?3 AND m.revoked_at IS NULL
         AND c.valid_from<=coalesce(?4,unixepoch())
         AND (c.valid_until IS NULL OR c.valid_until>coalesce(?4,unixepoch()))
         ORDER BY c.valid_from DESC,c.source_id DESC LIMIT 1"
    );
    Ok(db
        .query_row(
            &sql,
            params![workspace, key(subject), key(field), at],
            map_claim,
        )
        .optional()?)
}

pub fn history(db: &Connection, workspace: &str, subject: &str, field: &str) -> Result<Vec<Claim>> {
    let sql = format!(
        "{CLAIMS} WHERE c.workspace=?1 AND c.subject_key=?2 AND c.field_key=?3 AND m.revoked_at IS NULL
         ORDER BY c.valid_from,c.source_id"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(params![workspace, key(subject), key(field)], map_claim)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn retract(db: &mut Connection, workspace: &str, id: i64, at: Option<i64>) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now: i64 = tx.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
    let effective = at.unwrap_or(now);
    ensure!(
        (0..=now).contains(&effective),
        "effective time must be between the Unix epoch and now"
    );
    let updated = tx.execute(
        "UPDATE claim SET valid_until=?1,closed_at=?2
         WHERE workspace=?3 AND source_id=?4 AND valid_until IS NULL AND valid_from<=?1",
        params![effective, now, workspace, id],
    )?;
    ensure!(
        updated == 1,
        "retraction requires a current claim and a valid effective time"
    );
    tx.commit()?;
    Ok(())
}

pub fn mention(db: &mut Connection, workspace: &str, id: i64, entity: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    link(&tx, workspace, id, entity)?;
    tx.commit()?;
    Ok(())
}

fn link(db: &Connection, workspace: &str, id: i64, entity: &str) -> Result<()> {
    let normalized = key(entity);
    ensure!(!normalized.is_empty(), "empty entity name");
    db.execute(
        "INSERT INTO entity(workspace,key,label) VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
        params![workspace, normalized, entity.trim()],
    )?;
    db.execute(
        "INSERT INTO mention(workspace,source_id,entity_key) VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
        params![workspace,id,normalized],
    ).context("cannot link source and entity outside their workspace")?;
    Ok(())
}
