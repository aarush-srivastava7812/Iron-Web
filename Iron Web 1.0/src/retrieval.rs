use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, HashSet};

use crate::embedding::DIM;

const CANDIDATES: usize = 100;
const RESULTS: usize = 20;
const PROTECTED_HYBRID_RESULTS: usize = 4;
const RRF_K: usize = 60;
const GRAPH_SEEDS: usize = 8;
const GRAPH_ENTITIES: usize = 3;
const GRAPH_NEIGHBORS: usize = 4;
const GRAPH_ADDITIONS: usize = 24;

#[derive(Clone, Copy)]
pub enum SearchMode {
    Vector,
    Hybrid,
    Graph,
}

pub struct Hit {
    pub id: i64,
    pub score: f32,
    pub kind: String,
    pub text: String,
    pub via: Option<GraphPath>,
    pub fuzzy: Option<f32>,
}

pub struct GraphPath {
    pub seed_id: i64,
    pub entity: String,
}

#[derive(Default)]
struct Candidate {
    passage: i64,
    score: f32,
    exact: bool,
    seed: bool,
    via: Option<GraphPath>,
    fuzzy: Option<f32>,
}

pub fn search(
    db: &Connection,
    workspace: &str,
    text: &str,
    query: &[f32],
    profile: &str,
    hybrid: bool,
) -> Result<Vec<Hit>> {
    let mode = if hybrid {
        SearchMode::Hybrid
    } else {
        SearchMode::Vector
    };
    search_with_mode(db, workspace, text, query, profile, mode)
}

pub fn search_with_mode(
    db: &Connection,
    workspace: &str,
    text: &str,
    query: &[f32],
    profile: &str,
    mode: SearchMode,
) -> Result<Vec<Hit>> {
    search_at(db, workspace, text, query, profile, mode, RESULTS)
}

pub fn search_at(
    db: &Connection,
    workspace: &str,
    text: &str,
    query: &[f32],
    profile: &str,
    mode: SearchMode,
    limit: usize,
) -> Result<Vec<Hit>> {
    ensure!((1..=CANDIDATES).contains(&limit), "invalid retrieval limit");
    ensure!(query.len() == DIM, "invalid query dimensions");
    let tx = db.unchecked_transaction()?;
    let hybrid = !matches!(mode, SearchMode::Vector);
    let vectors = vector_candidates(&tx, workspace, query, profile)?;
    let mut candidates = BTreeMap::new();
    for (rank, (id, passage, cosine)) in vectors.into_iter().enumerate() {
        let score = if hybrid { rank_score(rank) } else { cosine };
        candidates.insert(
            id,
            Candidate {
                passage,
                score,
                seed: cosine >= 0.30,
                ..Candidate::default()
            },
        );
    }
    if hybrid {
        for (rank, (id, passage, exact)) in lexical_candidates(&tx, workspace, text)?
            .into_iter()
            .enumerate()
        {
            let candidate = candidates.entry(id).or_default();
            candidate.score += rank_score(rank);
            candidate.passage = passage;
            candidate.exact = exact;
            candidate.seed = true;
        }
    }
    let mut protected = BTreeMap::new();
    let mut typed = BTreeMap::new();
    if matches!(mode, SearchMode::Graph) {
        let mut baseline: Vec<_> = candidates.iter().collect();
        baseline.sort_unstable_by(|a, b| {
            b.1.exact
                .cmp(&a.1.exact)
                .then(b.1.score.total_cmp(&a.1.score))
                .then(a.0.cmp(b.0))
        });
        for (rank, (&id, _)) in baseline
            .into_iter()
            .take(PROTECTED_HYBRID_RESULTS)
            .enumerate()
        {
            protected.insert(id, rank);
        }
        expand_mentions(&tx, workspace, text, &mut candidates)?;
        apply_freshness(&tx, workspace, &mut candidates)?;
        if let Some(path) = crate::paths::matching(&tx, workspace, text)? {
            for (slot, (_, id)) in crate::paths::evidence(&tx, workspace, path)?
                .into_iter()
                .enumerate()
            {
                if let std::collections::btree_map::Entry::Vacant(entry) = candidates.entry(id) {
                    let passage = tx.query_row(
                        "SELECT min(id) FROM passage WHERE source_id=?1",
                        [id],
                        |r| r.get(0),
                    )?;
                    entry.insert(Candidate {
                        passage,
                        ..Candidate::default()
                    });
                }
                typed.entry(id).or_insert(slot);
            }
        }
    }
    let mut ranked: Vec<_> = candidates.into_iter().collect();
    ranked.sort_unstable_by(|a, b| {
        typed
            .get(&a.0)
            .copied()
            .unwrap_or(usize::MAX)
            .cmp(&typed.get(&b.0).copied().unwrap_or(usize::MAX))
            .then_with(|| {
                protected
                    .get(&a.0)
                    .copied()
                    .unwrap_or(RESULTS)
                    .cmp(&protected.get(&b.0).copied().unwrap_or(RESULTS))
            })
            .then(b.1.exact.cmp(&a.1.exact))
            .then_with(|| b.1.score.total_cmp(&a.1.score))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut hydrate = tx.prepare(
        "SELECT m.kind,p.body FROM searchable_memory m JOIN passage p ON p.source_id=m.id
         WHERE m.workspace=?1 AND m.id=?2 AND p.id=?3",
    )?;
    let hits = ranked
        .into_iter()
        .take(limit)
        .map(|(id, candidate)| {
            hydrate.query_row(params![workspace, id, candidate.passage], |r| {
                Ok(Hit {
                    id,
                    score: candidate.score,
                    kind: r.get(0)?,
                    text: r.get(1)?,
                    via: candidate.via,
                    fuzzy: candidate.fuzzy,
                })
            })
        })
        .collect::<rusqlite::Result<_>>()?;
    drop(hydrate);
    tx.commit()?;
    Ok(hits)
}

fn rank_score(rank: usize) -> f32 {
    1.0 / (RRF_K + rank + 1) as f32
}

fn expand_mentions(
    db: &Connection,
    workspace: &str,
    query: &str,
    candidates: &mut BTreeMap<i64, Candidate>,
) -> Result<()> {
    let normalized = phrase(query);
    let query_words: HashSet<_> = normalized
        .split_whitespace()
        .filter(|word| word.len() >= 3)
        .collect();
    let mut seeds: Vec<_> = candidates
        .iter()
        .filter(|(_, hit)| hit.seed)
        .map(|(&id, hit)| (id, hit.score, hit.exact))
        .collect();
    seeds.sort_unstable_by(|a, b| b.2.cmp(&a.2).then(b.1.total_cmp(&a.1)).then(a.0.cmp(&b.0)));
    let seed_ids: HashSet<_> = seeds.iter().take(GRAPH_SEEDS).map(|seed| seed.0).collect();
    let mut entities = db.prepare(
        "SELECT e.key,e.label FROM mention l JOIN entity e ON e.workspace=l.workspace AND e.key=l.entity_key
         WHERE l.workspace=?1 AND l.source_id=?2 ORDER BY e.key",
    )?;
    let mut neighbors = db.prepare(
        "SELECT l.source_id,p.id,m.source_text FROM mention l
         JOIN searchable_memory m ON m.workspace=l.workspace AND m.id=l.source_id
         JOIN passage p ON p.id=(SELECT min(id) FROM passage WHERE source_id=m.id)
         WHERE l.workspace=?1 AND l.entity_key=?2 AND l.source_id<>?3
         ORDER BY l.source_id LIMIT 128",
    )?;
    let mut added = 0;
    for (rank, &(seed, _, _)) in seeds.iter().take(GRAPH_SEEDS).enumerate() {
        let labels = entities.query_map(params![workspace, seed], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut labels = labels.collect::<rusqlite::Result<Vec<_>>>()?;
        labels.retain(|(_, label)| normalized.contains(&phrase(label)));
        labels.sort_unstable_by_key(|(_, label)| std::cmp::Reverse(phrase(label).len()));
        for (key, label) in labels.into_iter().take(GRAPH_ENTITIES) {
            let rows = neighbors.query_map(params![workspace, key, seed], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut related = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            related.sort_by_cached_key(|(id, _, body)| {
                let overlap = phrase(body)
                    .split_whitespace()
                    .filter(|word| query_words.contains(word))
                    .collect::<HashSet<_>>()
                    .len();
                (
                    std::cmp::Reverse(overlap),
                    std::cmp::Reverse(
                        candidates
                            .get(id)
                            .map_or(0, |candidate| (candidate.score * 1_000_000.0) as u32),
                    ),
                    *id,
                )
            });
            for (id, passage, _) in related.into_iter().take(GRAPH_NEIGHBORS) {
                if seed_ids.contains(&id) {
                    continue;
                }
                if let std::collections::btree_map::Entry::Vacant(entry) = candidates.entry(id) {
                    if added >= GRAPH_ADDITIONS {
                        continue;
                    }
                    entry.insert(Candidate {
                        passage,
                        ..Candidate::default()
                    });
                    added += 1;
                }
                let candidate = candidates.get_mut(&id).unwrap();
                if candidate.via.is_none() {
                    candidate.score += 0.012 / (rank + 1) as f32;
                    candidate.via = Some(GraphPath {
                        seed_id: seed,
                        entity: label.clone(),
                    });
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn phrase(text: &str) -> String {
    let words = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    format!(" {words} ")
}

fn apply_freshness(
    db: &Connection,
    workspace: &str,
    candidates: &mut BTreeMap<i64, Candidate>,
) -> Result<()> {
    let now: i64 = db.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
    let mut claim = db.prepare(
        "SELECT m.kind,m.recorded_at FROM claim c JOIN memory m ON m.workspace=c.workspace AND m.id=c.source_id
         WHERE c.workspace=?1 AND c.source_id=?2",
    )?;
    for (id, candidate) in candidates {
        let mut rows = claim.query(params![workspace, id])?;
        if let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let recorded: i64 = row.get(1)?;
            let score = match kind.as_str() {
                "instruction" | "rule" => continue,
                "preference" => fuzzy_score(now.saturating_sub(recorded), 90.0),
                _ => fuzzy_score(now.saturating_sub(recorded), 30.0),
            };
            candidate.fuzzy = Some(score);
            candidate.score += 0.003 * score;
        }
    }
    Ok(())
}

fn fuzzy_score(age_seconds: i64, half_life_days: f32) -> f32 {
    let freshness = 2f32.powf(-(age_seconds.max(0) as f32) / (86_400.0 * half_life_days));
    // The original Sugeno controller has equally spaced centers and a full product
    // rule base with additive consequents. Its blended result is the weighted sum
    // of the interpolated centers. Explicit claims have one source and no modeled conflicts.
    let center = |x| 0.1 + 0.9 * x;
    let blend = 0.30 * center(freshness)
        + 0.40 * center(1.0)
        + 0.15 * center(1.0 / 3.0)
        + 0.15 * center(1.0);
    0.99 * blend * freshness
}

fn vector_candidates(
    db: &Connection,
    workspace: &str,
    query: &[f32],
    profile: &str,
) -> Result<Vec<(i64, i64, f32)>> {
    let mut stmt = db.prepare(
        "SELECT m.id,p.id,p.embedding FROM searchable_memory m JOIN passage p ON p.source_id=m.id
         WHERE m.workspace=?1 AND p.profile=?2 ORDER BY m.id,p.id",
    )?;
    let mut rows = stmt.query(params![workspace, profile])?;
    let mut hits: Vec<(i64, i64, f32)> = Vec::new();
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        let passage = row.get(1)?;
        let bytes = row.get_ref(2)?.as_blob()?;
        ensure!(bytes.len() == DIM * 4, "invalid stored embedding");
        let score = bytes
            .chunks_exact(4)
            .zip(query)
            .map(|(chunk, q)| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) * q)
            .sum::<f32>();
        if let Some(previous) = hits.last_mut().filter(|hit| hit.0 == id) {
            if score > previous.2 {
                *previous = (id, passage, score);
            }
        } else {
            hits.push((id, passage, score));
        }
    }
    let order = |a: &(i64, i64, f32), b: &(i64, i64, f32)| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0));
    if hits.len() > CANDIDATES {
        hits.select_nth_unstable_by(CANDIDATES, order);
        hits.truncate(CANDIDATES);
    }
    hits.sort_unstable_by(order);
    Ok(hits)
}

fn lexical_candidates(
    db: &Connection,
    workspace: &str,
    query: &str,
) -> Result<Vec<(i64, i64, bool)>> {
    let query = query.trim();
    let terms: Vec<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .take(32)
        .collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let exact = query.split_whitespace().count() == 1
        && query
            .chars()
            .any(|c| matches!(c, '.' | '-' | '_' | '/' | '\\'))
        && terms.len() > 1;
    let expression = if exact {
        format!("\"{}\"", terms.join(" "))
    } else {
        terms
            .iter()
            .map(|term| format!("\"{term}\""))
            .collect::<Vec<_>>()
            .join(" OR ")
    };
    let mut stmt = db.prepare(
        "SELECT m.id,p.id,
                 CASE WHEN ?3 THEN instr(lower(p.body), lower(?4)) > 0 ELSE 0 END AS exact
         FROM passage_fts JOIN passage p ON p.id=passage_fts.rowid
         JOIN searchable_memory m ON m.id=p.source_id
         WHERE passage_fts MATCH ?1 AND m.workspace=?2
         ORDER BY exact DESC, bm25(passage_fts), m.id, p.id",
    )?;
    let mut rows = stmt.query(params![expression, workspace, exact, query])?;
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    while hits.len() < CANDIDATES {
        let Some(row) = rows.next()? else {
            break;
        };
        let id = row.get(0)?;
        if seen.insert(id) {
            hits.push((id, row.get(1)?, row.get(2)?));
        }
    }
    Ok(hits)
}
