use crate::{embedding::Encoder, evaluation, graph, storage};
use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
    time::Instant,
};

struct Case {
    id: String,
    workspace: String,
    category: u64,
    question: String,
    evidence: Vec<String>,
}

pub fn run(db: &mut Connection, input: &[u8]) -> Result<Value> {
    let conversations: Vec<Value> = serde_json::from_slice(input)?;
    let mut groups: BTreeMap<(String, u64), Vec<Case>> = BTreeMap::new();
    for (i, record) in conversations.iter().enumerate() {
        let workspace = format!("locomo-{}", i + 1);
        for (j, qa) in record["qa"]
            .as_array()
            .context("missing QA list")?
            .iter()
            .enumerate()
        {
            let category = qa["category"].as_u64().context("invalid category")?;
            let case = Case {
                id: format!("{workspace}-{}", j + 1),
                workspace: workspace.clone(),
                category,
                question: qa["question"].as_str().context("missing question")?.into(),
                evidence: qa["evidence"]
                    .as_array()
                    .context("missing evidence list")?
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .collect(),
            };
            groups
                .entry((workspace.clone(), category))
                .or_default()
                .push(case);
        }
    }
    let mut order = Vec::new();
    for group in groups.values_mut() {
        group.sort_by_cached_key(|case| Sha256::digest(format!("iron-web-locomo-v1:{}", case.id)));
        let size = group.len();
        order.extend(
            group
                .drain(..)
                .enumerate()
                .map(|(rank, case)| ((rank as f64 + 0.5) / size as f64, case)),
        );
    }
    order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id.cmp(&b.1.id)));
    let population = order.len();
    let counts: Vec<_> = [5, 10, 20].map(|x| (population * x + 50) / 100).into();
    ensure!(population > 0, "empty benchmark");
    let max = *counts.last().unwrap();
    let used: BTreeSet<_> = order
        .iter()
        .take(max)
        .map(|(_, c)| c.workspace.as_str())
        .collect();
    let mut encoder = Encoder::open()?;
    let started = Instant::now();
    let mut turn_ids = BTreeMap::new();
    let mut source_count = 0;
    for (i, record) in conversations.iter().enumerate() {
        let workspace = format!("locomo-{}", i + 1);
        if !used.contains(workspace.as_str()) {
            continue;
        }
        let conversation = record["conversation"]
            .as_object()
            .context("missing conversation")?;
        let mut sessions = BTreeMap::new();
        for (name, session) in conversation {
            let Some(number) = name
                .strip_prefix("session_")
                .and_then(|part| part.parse::<u32>().ok())
            else {
                continue;
            };
            sessions.insert(number, session.as_array().context("invalid session")?);
        }
        let mut corpus = Vec::new();
        for (number, turns) in sessions {
            let date = conversation
                .get(&format!("session_{number}_date_time"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut text = format!("Session {number}. {date}\n");
            let mut keys = Vec::new();
            let mut terms = BTreeSet::new();
            for turn in turns {
                let speaker = turn["speaker"].as_str().context("missing speaker")?;
                let body = turn["text"].as_str().context("missing dialogue")?;
                let key = turn["dia_id"].as_str().context("missing dialogue ID")?;
                text.push_str(&format!("{speaker}: {body}\n"));
                if let Some(caption) = turn["blip_caption"].as_str() {
                    text.push_str(&format!("Image caption: {caption}\n"));
                }
                keys.push(key.to_owned());
                for word in body
                    .split(|c: char| !c.is_alphabetic())
                    .filter(|w| w.chars().count() >= 6)
                {
                    terms.insert(word.to_lowercase());
                }
            }
            let event = format!("session-{number}");
            let passages = encoder.passages(&text)?;
            let id = storage::save(
                db,
                &workspace,
                "episode",
                &text,
                Some(&event),
                &encoder.profile,
                &passages,
            )?;
            source_count += 1;
            for key in keys {
                turn_ids.insert((workspace.clone(), key), id);
            }
            corpus.push((id, terms));
        }
        let mut frequency = BTreeMap::new();
        for (_, terms) in &corpus {
            for term in terms {
                *frequency.entry(term).or_insert(0usize) += 1;
            }
        }
        // Only shared, comparatively rare terms create links. No QA annotations enter storage.
        for (id, terms) in &corpus {
            let mut links: Vec<_> = terms
                .iter()
                .filter(|term| (2..=8).contains(&frequency[term]))
                .collect();
            links.sort_unstable_by_key(|term| {
                (frequency[*term], std::cmp::Reverse(term.len()), *term)
            });
            for term in links.into_iter().take(8) {
                graph::mention(db, &workspace, *id, term)?;
            }
        }
    }
    let index_ms = started.elapsed().as_millis();
    let mut rows = Vec::new();
    let mut coverage = BTreeMap::new();
    for (_, case) in order.iter().take(max) {
        let gold: BTreeSet<_> = case
            .evidence
            .iter()
            .filter_map(|id| turn_ids.get(&(case.workspace.clone(), id.clone())))
            .copied()
            .collect();
        let unmapped = case
            .evidence
            .iter()
            .filter(|id| !turn_ids.contains_key(&(case.workspace.clone(), (*id).clone())))
            .count();
        let status = if case.category == 5 {
            "adversarial"
        } else if gold.is_empty() || unmapped > 0 {
            "missing_evidence"
        } else {
            "scored"
        };
        coverage.insert(&case.id, status);
        if status == "scored" {
            rows.push(json!({"id":case.id,"workspace":case.workspace,"query":case.question,"gold_source_ids":gold}).to_string());
        }
    }
    let scored = evaluation::evaluate(db, &mut encoder, Cursor::new(rows.join("\n")))?;
    let by_id: BTreeMap<_, _> = scored["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["id"].as_str().unwrap(), row))
        .collect();
    let mut subsets = Vec::new();
    for (percent, count) in [5, 10, 20].into_iter().zip(counts) {
        let selected = &order[..count];
        let selected_results: Vec<_> = selected
            .iter()
            .filter_map(|(_, case)| by_id.get(case.id.as_str()))
            .collect();
        let mut summaries = Vec::new();
        for mode in ["vector", "hybrid", "graph"] {
            let runs: Vec<_> = selected_results
                .iter()
                .map(|row| {
                    row["runs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|run| run["mode"] == mode)
                        .unwrap()
                })
                .collect();
            let n = runs.len() as f64;
            let mean = |field: &str| {
                runs.iter()
                    .map(|run| run[field].as_f64().unwrap())
                    .sum::<f64>()
                    / n
            };
            summaries.push(json!({"mode":mode,"recall_at_5":mean("recall_at_5"),"recall_at_20":mean("recall_at_20"),
                "hit_at_5":runs.iter().filter(|run|run["recall_at_5"].as_f64().unwrap()>0.0).count() as f64/n,
                "mrr_at_5":mean("reciprocal_rank_at_5"),"mean_retrieval_ms":mean("retrieval_ms")}));
        }
        let mut exclusions = BTreeMap::new();
        for (_, case) in selected {
            *exclusions.entry(coverage[&case.id]).or_insert(0) += 1;
        }
        subsets.push(
            json!({"percent":percent,"sampled":count,"coverage":exclusions,"metrics":summaries,
            "ids":selected.iter().map(|(_,case)|&case.id).collect::<Vec<_>>() }),
        );
    }
    Ok(
        json!({"schema":"iron_web_locomo_retrieval_v1","dataset_sha256":format!("{:x}",Sha256::digest(input)),
        "questions":population,"workspaces":used.len(),"indexed_sessions":source_count,"index_ms":index_ms,
        "subsets":subsets,"evaluation":scored}),
    )
}
