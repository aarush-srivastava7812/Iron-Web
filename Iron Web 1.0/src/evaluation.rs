use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{collections::BTreeSet, io::BufRead, time::Instant};

use crate::{
    embedding::Encoder,
    retrieval::{self, SearchMode},
};

pub fn evaluate(db: &Connection, encoder: &mut Encoder, input: impl BufRead) -> Result<Value> {
    let modes = [
        ("vector", SearchMode::Vector),
        ("hybrid", SearchMode::Hybrid),
        ("graph", SearchMode::Graph),
    ];
    let mut rows = Vec::new();
    let mut ids = BTreeSet::new();
    let mut totals = [(0.0f64, 0.0f64); 3];
    for (line_number, line) in input.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let row: Value = serde_json::from_str(&line)
            .with_context(|| format!("parsing evaluation line {}", line_number + 1))?;
        let string = |field: &str| {
            row[field]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .with_context(|| format!("evaluation line {} needs {field}", line_number + 1))
        };
        let id = string("id")?;
        ensure!(ids.insert(id.to_owned()), "duplicate evaluation ID {id}");
        let workspace = string("workspace")?;
        let query = string("query")?;
        let gold = row["gold_source_ids"]
            .as_array()
            .context("gold_source_ids must be an array")?
            .iter()
            .map(|id| {
                id.as_i64()
                    .filter(|id| *id > 0)
                    .context("gold source ID must be a positive integer")
            })
            .collect::<Result<BTreeSet<_>>>()?;
        ensure!(
            !gold.is_empty(),
            "case {id} needs at least one gold source ID"
        );
        for &gold_id in &gold {
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM searchable_memory WHERE workspace=?1 AND id=?2)",
                rusqlite::params![workspace, gold_id],
                |r| r.get(0),
            )?;
            ensure!(
                exists,
                "case {id} refers to ineligible source {gold_id} in scope {workspace}"
            );
        }

        let time = Instant::now();
        let embedding = encoder
            .embed(vec![query])?
            .pop()
            .context("missing query embedding")?;
        let embedding_ms = time.elapsed().as_secs_f64() * 1000.0;
        let mut runs = Vec::new();
        // Rotate execution order to reduce fixed-order cache effects.
        for offset in 0..modes.len() {
            let index = (rows.len() + offset) % modes.len();
            let (name, mode) = modes[index];
            let time = Instant::now();
            let hits =
                retrieval::search_at(db, workspace, query, &embedding, &encoder.profile, mode, 20)?;
            let elapsed = time.elapsed().as_secs_f64() * 1000.0;
            let found: Vec<_> = hits.iter().map(|hit| hit.id).collect();
            let recall = found
                .iter()
                .take(5)
                .filter(|key| gold.contains(key))
                .count() as f64
                / gold.len() as f64;
            let reciprocal = found
                .iter()
                .take(5)
                .position(|key| gold.contains(key))
                .map_or(0.0, |i| 1.0 / (i + 1) as f64);
            totals[index].0 += recall;
            totals[index].1 += reciprocal;
            let recall20 =
                found.iter().filter(|key| gold.contains(key)).count() as f64 / gold.len() as f64;
            runs.push(json!({"mode":name,"source_ids":found.iter().take(5).collect::<Vec<_>>(),"source_ids_at_20":found,"recall_at_5":recall,"recall_at_20":recall20,"reciprocal_rank_at_5":reciprocal,"retrieval_ms":elapsed}));
        }
        rows.push(json!({"id":id,"embedding_ms":embedding_ms,"runs":runs}));
    }
    ensure!(!rows.is_empty(), "evaluation input is empty");
    let count = rows.len() as f64;
    let summary=modes.iter().zip(totals).map(|((name,_),(recall,mrr))| json!({"mode":name,"mean_recall_at_5":recall/count,"mrr_at_5":mrr/count})).collect::<Vec<_>>();
    Ok(
        json!({"schema":"iron_web_retrieval_eval_v1","device":encoder.device,"profile":encoder.profile,"cases":rows,"summary":summary}),
    )
}
