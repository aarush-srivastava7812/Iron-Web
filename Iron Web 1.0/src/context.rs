use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::{collections::HashSet, time::Instant};

use crate::{
    embedding::Encoder,
    paths,
    retrieval::{self, SearchMode},
};

fn revision(db: &Connection) -> Result<i64> {
    Ok(
        db.query_row("SELECT revision FROM memory_revision WHERE id=1", [], |r| {
            r.get(0)
        })?,
    )
}

pub struct Request<'a> {
    pub workspace: &'a str,
    pub run: &'a str,
    pub agent: &'a str,
    pub budget: usize,
    pub query: &'a str,
    pub paths: &'a [i64],
}

pub fn prepare(db: &mut Connection, encoder: &mut Encoder, request: Request<'_>) -> Result<Value> {
    let Request {
        workspace,
        run,
        agent,
        budget,
        query,
        paths: requested,
    } = request;
    ensure!(
        [workspace, run, agent].iter().all(|v| !v.trim().is_empty()),
        "workspace, run and agent are required"
    );
    ensure!(
        (1..=8192).contains(&budget) && requested.len() <= 4,
        "context budget must be 1–8192 tokens with at most four saved paths"
    );
    let start = Instant::now();
    let snapshot = revision(db)?;
    let query_vector = encoder
        .embed(vec![query])?
        .pop()
        .ok_or_else(|| anyhow::anyhow!("missing query embedding"))?;
    let hits = retrieval::search_with_mode(
        db,
        workspace,
        query,
        &query_vector,
        &encoder.profile,
        SearchMode::Graph,
    )?;
    let retrieved: Vec<_> = hits.iter().map(|hit| {
        json!({"source_id":hit.id,"score":hit.score,"fuzzy":hit.fuzzy,"via_seed_id":hit.via.as_ref().map(|p| p.seed_id)})
    }).collect();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(
        snapshot == revision(&tx)?,
        "memory changed during retrieval; retry"
    );
    let mut body = String::new();
    let mut selected = Vec::new();
    let mut seen = HashSet::new();
    let mut included_paths = Vec::new();
    let automatic = if requested.is_empty() {
        paths::matching(&tx, workspace, query)?
    } else {
        None
    };
    for path in requested.iter().copied().chain(automatic) {
        let evidence = paths::evidence(&tx, workspace, path)?;
        let mut proposed = body.clone();
        let mut additions = Vec::new();
        for (_, id) in evidence {
            if !seen.contains(&id) && !additions.contains(&id) {
                let text: String = tx.query_row(
                    "SELECT source_text FROM searchable_memory WHERE workspace=?1 AND id=?2",
                    params![workspace, id],
                    |r| r.get(0),
                )?;
                proposed.push_str(&format!("[source {id}] {text}\n"));
                additions.push(id);
            }
        }
        if encoder.token_count(&proposed)? <= budget {
            body = proposed;
            for id in additions {
                selected.push(id);
                seen.insert(id);
            }
            included_paths.push(json!({"id":path,"edge_ids":[evidence[0].0,evidence[1].0],"source_ids":[evidence[0].1,evidence[1].1]}));
        }
    }
    for hit in &hits {
        if seen.contains(&hit.id) {
            continue;
        }
        let proposed = format!("{body}[source {}] {}\n", hit.id, hit.text);
        if encoder.token_count(&proposed)? <= budget {
            body = proposed;
            selected.push(hit.id);
            seen.insert(hit.id);
        }
    }
    let tokens = encoder.token_count(&body)?;
    tx.execute("INSERT INTO context_receipt(workspace,run,agent,captured_at,revision,budget,tokens,elapsed_ms,retrieved,selected,paths)
                VALUES(?1,?2,?3,unixepoch(),?4,?5,?6,?7,?8,?9,?10)",
        params![workspace,run,agent,snapshot,budget,tokens,start.elapsed().as_millis() as i64,json!(retrieved).to_string(),json!(selected).to_string(),json!(included_paths).to_string()])?;
    let id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(
        json!({"packet_id":id,"revision":snapshot,"status":"prepared","tokens":tokens,"budget":budget,
        "source_ids":selected,"paths":included_paths,"context":body}),
    )
}

pub fn acknowledge(db: &mut Connection, space: &str, id: i64, agent: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row: Option<(i64,Option<i64>)> = tx.query_row(
        "SELECT revision,delivered_at FROM context_receipt WHERE workspace=?1 AND id=?2 AND agent=?3",
        params![space,id,agent],|r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    let (snapshot, delivered) =
        row.ok_or_else(|| anyhow::anyhow!("packet not found for this workspace and agent"))?;
    if delivered.is_none() {
        ensure!(
            snapshot == revision(&tx)?,
            "packet is stale; prepare fresh context"
        );
        tx.execute(
            "UPDATE context_receipt SET delivered_at=unixepoch() WHERE id=?1",
            [id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn snapshot(db: &Connection, space: &str) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let rev = revision(&tx)?;
    let now: i64 = tx.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
    let mut receipts=tx.prepare("SELECT id,run,agent,captured_at,revision,budget,tokens,elapsed_ms,retrieved,selected,paths,delivered_at
        FROM context_receipt WHERE workspace=?1 ORDER BY id DESC LIMIT 101")?;
    let mut rows = receipts.query([space])?;
    let mut packets = Vec::new();
    while let Some(r) = rows.next()? {
        let parse = |i| -> Result<Value> { Ok(serde_json::from_str(&r.get::<_, String>(i)?)?) };
        packets.push(json!({"id":r.get::<_,i64>(0)?,"run":r.get::<_,String>(1)?,"agent":r.get::<_,String>(2)?,
            "captured_at":r.get::<_,i64>(3)?,"revision":r.get::<_,i64>(4)?,"budget":r.get::<_,i64>(5)?,"tokens":r.get::<_,i64>(6)?,
            "elapsed_ms":r.get::<_,i64>(7)?,"retrieved":parse(8)?,"selected":parse(9)?,"paths":parse(10)?,"delivered_at":r.get::<_,Option<i64>>(11)?}));
    }
    let truncated = packets.len() > 100;
    packets.truncate(100);
    drop(rows);
    drop(receipts);
    let mut claims = tx.prepare(
        "SELECT c.source_id,c.valid_from,c.valid_until,c.closed_at,c.supersedes,m.recorded_at
      FROM claim c JOIN memory m ON m.id=c.source_id AND m.workspace=c.workspace
      WHERE c.workspace=?1 AND m.revoked_at IS NULL ORDER BY c.source_id DESC LIMIT 101",
    )?;
    let versions=claims.query_map([space],|r| Ok(json!({"source_id":r.get::<_,i64>(0)?,"valid_from":r.get::<_,i64>(1)?,
        "valid_until":r.get::<_,Option<i64>>(2)?,"closed_at":r.get::<_,Option<i64>>(3)?,"supersedes":r.get::<_,Option<i64>>(4)?,
        "recorded_at":r.get::<_,Option<i64>>(5)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(claims);
    tx.commit()?;
    Ok(
        json!({"schema":"iron_web_core_inspector_v1","workspace":space,"captured_at":now,"revision":rev,
        "packets_truncated":truncated,"claims_truncated":versions.len()>100,"packets":packets,"claims":versions.into_iter().take(100).collect::<Vec<_>>()}),
    )
}
