use anyhow::{bail, ensure, Context, Result};
use iron_web::{context, embedding::Encoder, evaluation, graph, paths, retrieval, storage};
use std::{env, path::Path};

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let db_path = env::var("IRON_DB").unwrap_or_else(|_| "memory.sqlite".into());
    match args.as_slice() {
        [cmd] if cmd == "check" => {
            let mut encoder = Encoder::open()?;
            let mut vectors = encoder.embed(vec!["Local memory engine check"])?;
            let dimension = vectors.pop().context("model returned no embedding")?.len();
            println!(
                "device requested: {} | embedding: {dimension} dimensions",
                encoder.device
            );
        }
        [cmd, space, kind, text, optional @ ..] if cmd == "remember" && optional.len() <= 1 => {
            ensure!(
                !space.trim().is_empty() && storage::KINDS.contains(&kind.as_str()),
                "invalid workspace or kind"
            );
            ensure!(!text.trim().is_empty(), "empty input");
            let event = optional.first().map(String::as_str);
            ensure!(
                event.is_none_or(|value| !value.trim().is_empty()),
                "empty event ID"
            );
            let mut db = storage::open(Path::new(&db_path))?;
            if let Some(event) = event {
                if let Some(id) = storage::event_source(&db, space, event, kind, text)? {
                    println!("saved memory {id}");
                    return Ok(());
                }
            }
            let mut encoder = Encoder::open()?;
            let passages = encoder.passages(text)?;
            let id = storage::save(
                &mut db,
                space,
                kind,
                text,
                event,
                &encoder.profile,
                &passages,
            )?;
            println!("saved memory {id}");
        }
        [cmd, space, text]
            if matches!(
                cmd.as_str(),
                "search" | "search-vector" | "search-hybrid" | "search-explain"
            ) =>
        {
            ensure!(!space.trim().is_empty(), "empty workspace");
            let db = storage::open(Path::new(&db_path))?;
            let mut encoder = Encoder::open()?;
            let query = encoder
                .embed(vec![text])?
                .pop()
                .context("model returned no embedding")?;
            let mode = match cmd.as_str() {
                "search-vector" => retrieval::SearchMode::Vector,
                "search-hybrid" => retrieval::SearchMode::Hybrid,
                _ => retrieval::SearchMode::Graph,
            };
            let hits =
                retrieval::search_with_mode(&db, space, text, &query, &encoder.profile, mode)?;
            for hit in hits {
                println!("{}\t{:.4}\t{}\t{}", hit.id, hit.score, hit.kind, hit.text);
                if cmd == "search-explain" {
                    if let Some(path) = hit.via {
                        println!("  graph seed {} through {}", path.seed_id, path.entity);
                    }
                    if let Some(score) = hit.fuzzy {
                        println!("  freshness score {score:.4}");
                    }
                }
            }
        }
        [cmd, space, kind, subject, field, value, optional @ ..]
            if cmd == "claim" && optional.len() <= 1 =>
        {
            let statement = graph::Statement {
                kind,
                subject,
                field,
                value,
                effective_at: timestamp(optional)?,
                supersedes: None,
            };
            write_claim(&mut storage::open(Path::new(&db_path))?, space, &statement)?;
        }
        [cmd, space, id, value, optional @ ..] if cmd == "correct" && optional.len() <= 1 => {
            let mut db = storage::open(Path::new(&db_path))?;
            let previous = graph::by_id(&db, space, id.parse().context("invalid claim ID")?)?;
            let statement = graph::Statement {
                kind: &previous.kind,
                subject: &previous.subject,
                field: &previous.field,
                value,
                effective_at: timestamp(optional)?,
                supersedes: Some(previous.id),
            };
            write_claim(&mut db, space, &statement)?;
        }
        [cmd, space, subject, field, optional @ ..] if cmd == "recall" && optional.len() <= 1 => {
            let db = storage::open(Path::new(&db_path))?;
            if let Some(claim) = graph::recall(&db, space, subject, field, timestamp(optional)?)? {
                print_claim(claim);
            }
        }
        [cmd, space, subject, field] if cmd == "history" => {
            let db = storage::open(Path::new(&db_path))?;
            for claim in graph::history(&db, space, subject, field)? {
                print_claim(claim);
            }
        }
        [cmd, space, id, optional @ ..] if cmd == "retract" && optional.len() <= 1 => {
            let mut db = storage::open(Path::new(&db_path))?;
            graph::retract(
                &mut db,
                space,
                id.parse().context("invalid claim ID")?,
                timestamp(optional)?,
            )?;
            println!("retracted claim {id}");
        }
        [cmd, space, id, entity] if cmd == "mention" => {
            let mut db = storage::open(Path::new(&db_path))?;
            graph::mention(
                &mut db,
                space,
                id.parse().context("invalid source ID")?,
                entity,
            )?;
            println!("linked source {id}");
        }
        [cmd, space, id] if cmd == "source" => {
            let db = storage::open(Path::new(&db_path))?;
            let source = storage::source(&db, space, id.parse().context("invalid source ID")?)?;
            let recorded = source
                .recorded_at
                .map_or_else(|| "unknown".into(), |time| time.to_string());
            println!(
                "{}\t{}\t{recorded}\n{}",
                source.id, source.kind, source.text
            );
        }
        [cmd, space, id, from, relation, to] if cmd == "edge" => {
            let mut db = storage::open(Path::new(&db_path))?;
            println!(
                "saved edge {}",
                paths::add_edge(&mut db, space, id.parse()?, from, relation, to)?
            );
        }
        [cmd, space, first, second] if cmd == "save-path" => {
            let mut db = storage::open(Path::new(&db_path))?;
            println!(
                "saved path {}",
                paths::save(&mut db, space, first.parse()?, second.parse()?)?
            );
        }
        [cmd, space, path] if cmd == "path" => {
            let db = storage::open(Path::new(&db_path))?;
            for (edge, source) in paths::evidence(&db, space, path.parse()?)? {
                println!("edge {edge}\tsource {source}");
            }
        }
        [cmd, space, run, agent, budget, query, selected @ ..] if cmd == "context" => {
            let mut db = storage::open(Path::new(&db_path))?;
            let mut encoder = Encoder::open()?;
            let selected = selected
                .iter()
                .map(|x| x.parse())
                .collect::<std::result::Result<Vec<i64>, _>>()?;
            let packet = context::prepare(
                &mut db,
                &mut encoder,
                context::Request {
                    workspace: space,
                    run,
                    agent,
                    budget: budget.parse()?,
                    query,
                    paths: &selected,
                },
            )?;
            println!("{packet}");
        }
        [cmd, space, id, agent] if cmd == "ack-context" => {
            let mut db = storage::open(Path::new(&db_path))?;
            context::acknowledge(&mut db, space, id.parse()?, agent)?;
            println!("acknowledged packet {id}");
        }
        [cmd, space] if cmd == "snapshot" => {
            let db = storage::open(Path::new(&db_path))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&context::snapshot(&db, space)?)?
            );
        }
        [cmd, space, id] if cmd == "revoke-source" => {
            let mut db = storage::open(Path::new(&db_path))?;
            paths::revoke_source(&mut db, space, id.parse()?)?;
            println!("revoked source {id}");
        }
        [cmd, data] if cmd == "locomo" => {
            let input = std::fs::read(data)?;
            let mut db = storage::open(":memory:".as_ref())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&iron_web::locomo::run(&mut db, &input)?)?
            );
        }
        [cmd] if cmd == "evaluate" => {
            let db = storage::open(Path::new(&db_path))?;
            let mut encoder = Encoder::open()?;
            println!(
                "{}",
                serde_json::to_string_pretty(&evaluation::evaluate(
                    &db,
                    &mut encoder,
                    std::io::stdin().lock(),
                )?)?
            );
        }
        [cmd, space] if cmd == "reindex" => {
            ensure!(!space.trim().is_empty(), "empty workspace");
            let mut db = storage::open(Path::new(&db_path))?;
            let mut encoder = Encoder::open()?;
            let mut count = 0;
            while let Some(source) = storage::next_reindex(&db, space, &encoder.profile)? {
                let passages = encoder.passages(&source.text)?;
                storage::replace_passages(&mut db, &source, &encoder.profile, &passages)?;
                count += 1;
            }
            println!("reindexed {count} sources");
        }
        _ => bail!("see README.md for Core memory, graph, context and diagnostics commands"),
    }
    Ok(())
}

fn timestamp(args: &[String]) -> Result<Option<i64>> {
    args.first()
        .map(|value| {
            let parsed: i64 = value
                .parse()
                .context("expected a Unix timestamp in seconds")?;
            ensure!(parsed >= 0, "timestamp must be nonnegative");
            Ok(parsed)
        })
        .transpose()
}

fn write_claim(
    db: &mut rusqlite::Connection,
    workspace: &str,
    statement: &graph::Statement<'_>,
) -> Result<()> {
    let text = statement.source_text()?;
    let mut encoder = Encoder::open()?;
    let passages = encoder.passages(&text)?;
    let id = graph::record(db, workspace, statement, &encoder.profile, &passages)?;
    println!("saved claim {id}");
    Ok(())
}

fn print_claim(claim: graph::Claim) {
    let number = |value: Option<i64>| value.map_or_else(|| "-".into(), |x| x.to_string());
    println!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        claim.id,
        claim.kind,
        claim.subject,
        claim.field,
        claim.value,
        claim.recorded_at,
        claim.valid_from,
        number(claim.valid_until),
        number(claim.closed_at),
        number(claim.supersedes),
    );
}
