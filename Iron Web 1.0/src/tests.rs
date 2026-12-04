use super::{embedding::DIM, retrieval, storage};
use anyhow::Result;
use rusqlite::Connection;

fn vector(index: usize) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    v[index] = 1.0;
    v
}

#[test]
fn lexical_and_vector_channels_return_scoped_source_after_reopen() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("memory.sqlite");
    let mut db = storage::open(&path)?;
    let text = "Draft release-notes-v2.md for the deployment.";
    let id = storage::save(
        &mut db,
        "a",
        "fact",
        text,
        Some("1"),
        "test",
        &[(0..text.len(), vector(0))],
    )?;
    let other = "Draft release_notes_v2.md for the deployment.";
    storage::save(
        &mut db,
        "a",
        "fact",
        other,
        Some("2"),
        "test",
        &[(0..other.len(), vector(1))],
    )?;
    storage::save(
        &mut db,
        "b",
        "rule",
        text,
        Some("1"),
        "test",
        &[(0..text.len(), vector(1))],
    )?;
    drop(db);

    let db = storage::open(&path)?;
    let keyword = retrieval::search(&db, "a", "release-notes-v2.md", &vector(1), "test", true)?;
    let semantic = retrieval::search(&db, "a", "shipment instructions", &vector(0), "test", true)?;
    assert_eq!(keyword[0].id, id);
    assert_eq!(semantic[0].id, id);
    assert_eq!(storage::source(&db, "a", id)?.text, text);
    assert!(storage::source(&db, "b", id).is_err());
    assert!(retrieval::search(
        &db,
        "missing",
        "release-notes-v2.md",
        &vector(0),
        "test",
        true
    )?
    .is_empty());
    Ok(())
}

#[test]
fn retries_are_idempotent_and_failed_writes_roll_back() -> Result<()> {
    let mut db = storage::open(":memory:".as_ref())?;
    let save = |db: &mut Connection, text: &str, event: &str, end: usize| {
        storage::save(
            db,
            "space",
            "fact",
            text,
            Some(event),
            "test",
            &[(0..end, vector(0))],
        )
    };
    let id = save(&mut db, "hello", "event", 5)?;
    assert_eq!(id, save(&mut db, "hello", "event", 5)?);
    assert!(save(&mut db, "world", "event", 5).is_err());
    assert!(save(&mut db, "broken", "wrong-range", 99).is_err());
    let count: i64 = db.query_row("SELECT count(*) FROM memory", [], |r| r.get(0))?;
    assert_eq!(count, 1);
    Ok(())
}

#[test]
fn legacy_source_survives_migration_and_reindex() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("legacy.sqlite");
    let db = Connection::open(&path)?;
    db.execute_batch(
        "CREATE TABLE memory (
        id INTEGER PRIMARY KEY, workspace TEXT NOT NULL, kind TEXT NOT NULL,
        source_text TEXT NOT NULL, embedding BLOB NOT NULL CHECK(length(embedding)=1536)
    ); CREATE INDEX memory_workspace ON memory(workspace);
    INSERT INTO memory VALUES (7,'space','preference','Résumé at report-v1.txt',zeroblob(1536));",
    )?;
    drop(db);

    let mut db = storage::open(&path)?;
    let text = "Résumé at report-v1.txt";
    assert_eq!(storage::source(&db, "space", 7)?.text, text);
    let old = retrieval::search(&db, "space", "report-v1.txt", &vector(0), "test", true)?;
    assert_eq!(old[0].id, 7);
    assert!(retrieval::search(&db, "space", "paraphrase", &vector(0), "test", false)?.is_empty());
    let source = storage::next_reindex(&db, "space", "test")?.unwrap();
    assert_eq!(source.recorded_at, None);
    storage::replace_passages(&mut db, &source, "test", &[(0..text.len(), vector(0))])?;
    assert!(storage::next_reindex(&db, "space", "test")?.is_none());
    assert_eq!(
        retrieval::search(&db, "space", "paraphrase", &vector(0), "test", false)?[0].id,
        7
    );
    assert!(
        retrieval::search(&db, "space", "paraphrase", &vector(0), "different", false)?.is_empty()
    );
    assert_eq!(
        retrieval::search(&db, "space", "report-v1.txt", &vector(0), "test", true)?[0].id,
        7
    );
    Ok(())
}

#[test]
fn corrections_are_atomic_scoped_and_keep_valid_time_history() -> Result<()> {
    use crate::graph::{self, Statement};
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("history.sqlite");
    let mut db = storage::open(&path)?;
    let mut statement = Statement {
        kind: "preference",
        subject: "User",
        field: "report format",
        value: "markdown",
        effective_at: Some(100),
        supersedes: None,
    };
    let text = statement.source_text()?;
    let old = graph::record(
        &mut db,
        "a",
        &statement,
        "test",
        &[(0..text.len(), vector(0))],
    )?;
    statement.value = "plain text";
    statement.effective_at = Some(200);
    statement.supersedes = Some(old);
    let text = statement.source_text()?;
    assert!(graph::record(
        &mut db,
        "b",
        &statement,
        "test",
        &[(0..text.len(), vector(0))]
    )
    .is_err());
    assert!(graph::record(&mut db, "a", &statement, "test", &[(0..9999, vector(0))]).is_err());
    assert_eq!(
        graph::recall(&db, "a", "user", "report format", None)?
            .unwrap()
            .id,
        old
    );
    let new = graph::record(
        &mut db,
        "a",
        &statement,
        "test",
        &[(0..text.len(), vector(1))],
    )?;
    assert!(graph::record(
        &mut db,
        "a",
        &statement,
        "test",
        &[(0..text.len(), vector(1))]
    )
    .is_err());
    drop(db);

    let mut db = storage::open(&path)?;
    assert_eq!(
        graph::recall(&db, "a", "User", "report format", Some(199))?
            .unwrap()
            .id,
        old
    );
    assert_eq!(
        graph::recall(&db, "a", "User", "report format", Some(200))?
            .unwrap()
            .id,
        new
    );
    let history = graph::history(&db, "a", "USER", "report format")?;
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].supersedes, Some(old));
    assert!(history[0].closed_at.is_some());
    let hits = retrieval::search_with_mode(
        &db,
        "a",
        "markdown",
        &vector(0),
        "test",
        retrieval::SearchMode::Graph,
    )?;
    assert_eq!(hits.iter().map(|hit| hit.id).collect::<Vec<_>>(), vec![new]);
    assert!(hits[0].fuzzy.is_some());
    graph::retract(&mut db, "a", new, Some(300))?;
    assert!(graph::recall(&db, "a", "User", "report format", None)?.is_none());
    assert_eq!(graph::history(&db, "a", "User", "report format")?.len(), 2);
    Ok(())
}

#[test]
fn only_one_of_two_writers_can_correct_the_same_version() -> Result<()> {
    use crate::graph::{self, Statement};
    use std::{
        sync::{Arc, Barrier},
        thread,
    };

    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("race.sqlite");
    let mut db = storage::open(&path)?;
    let initial = Statement {
        kind: "preference",
        subject: "User",
        field: "format",
        value: "Markdown",
        effective_at: Some(100),
        supersedes: None,
    };
    let text = initial.source_text()?;
    let id = graph::record(
        &mut db,
        "a",
        &initial,
        "test",
        &[(0..text.len(), vector(0))],
    )?;

    let barrier = Arc::new(Barrier::new(2));
    let writers: Vec<_> = ["plain", "HTML"]
        .into_iter()
        .map(|value| {
            let path = path.clone();
            let barrier = barrier.clone();
            thread::spawn(move || -> Result<bool> {
                let mut db = storage::open(&path);
                barrier.wait();
                let update = Statement {
                    kind: "preference",
                    subject: "User",
                    field: "format",
                    value,
                    effective_at: Some(200),
                    supersedes: Some(id),
                };
                let text = update.source_text()?;
                Ok(graph::record(
                    db.as_mut().map_err(|err| anyhow::anyhow!("{err}"))?,
                    "a",
                    &update,
                    "test",
                    &[(0..text.len(), vector(0))],
                )
                .is_ok())
            })
        })
        .collect();
    let mut accepted = 0;
    for writer in writers {
        accepted += usize::from(writer.join().expect("writer panicked")?);
    }
    assert_eq!(accepted, 1);
    assert_eq!(graph::history(&db, "a", "User", "format")?.len(), 2);
    Ok(())
}

#[test]
fn graph_expands_one_shared_entity_and_cannot_cross_workspace() -> Result<()> {
    use crate::graph;
    let mut db = storage::open(":memory:".as_ref())?;
    let save = |db: &mut Connection, scope: &str, text: &str, profile: &str| {
        storage::save(
            db,
            scope,
            "fact",
            text,
            None,
            profile,
            &[(0..text.len(), vector(0))],
        )
    };
    let seed = save(&mut db, "a", "Look up release-notes.md", "test")?;
    let neighbor = save(
        &mut db,
        "a",
        "The handbook lists editorial ownership",
        "other-profile",
    )?;
    let distant = save(
        &mut db,
        "a",
        "The ownership roster lives in the attic",
        "other-profile",
    )?;
    let private = save(&mut db, "b", "Confidential budget", "other-profile")?;
    graph::mention(&mut db, "a", seed, "Wayfinder")?;
    graph::mention(&mut db, "a", neighbor, "wayfinder")?;
    graph::mention(&mut db, "a", neighbor, "Editors")?;
    graph::mention(&mut db, "a", distant, "Editors")?;
    graph::mention(&mut db, "b", private, "Wayfinder")?;
    assert!(graph::mention(&mut db, "a", private, "Wayfinder").is_err());
    let baseline = retrieval::search(
        &db,
        "a",
        "Wayfinder release-notes.md",
        &vector(0),
        "test",
        true,
    )?;
    assert_eq!(baseline.len(), 1);
    let hits = retrieval::search_with_mode(
        &db,
        "a",
        "Wayfinder release-notes.md",
        &vector(0),
        "test",
        retrieval::SearchMode::Graph,
    )?;
    assert_eq!(
        hits.iter().map(|hit| hit.id).collect::<Vec<_>>(),
        vec![seed, neighbor]
    );
    let route = hits[1].via.as_ref().unwrap();
    assert_eq!(route.seed_id, seed);
    assert_eq!(route.entity, "Wayfinder");
    Ok(())
}

#[test]
fn saved_paths_and_receipts_fail_closed_on_scope_and_revocation() -> Result<()> {
    use crate::{context, paths};
    let mut db = storage::open(":memory:".as_ref())?;
    let input = "Parser v3 supports quoted delimiters.";
    let first = storage::save(
        &mut db,
        "test",
        "fact",
        input,
        None,
        "test",
        &[(0..input.len(), vector(0))],
    )?;
    let second = storage::save(
        &mut db,
        "test",
        "fact",
        input,
        None,
        "test",
        &[(0..input.len(), vector(0))],
    )?;
    let a = paths::add_edge(&mut db, "test", first, "CSV import", "uses", "parser v3")?;
    let b = paths::add_edge(
        &mut db,
        "test",
        second,
        "parser v3",
        "supports",
        "quoted delimiters",
    )?;
    assert!(paths::save(&mut db, "other", a, b).is_err());
    assert!(paths::save(&mut db, "test", b, a).is_err());
    let path = paths::save(&mut db, "test", a, b)?;
    assert_eq!(
        paths::evidence(&db, "test", path)?,
        [(a, first), (b, second)]
    );
    assert!(paths::evidence(&db, "other", path).is_err());

    db.execute("INSERT INTO context_receipt(workspace,run,agent,captured_at,revision,budget,tokens,elapsed_ms,retrieved,selected,paths)
        SELECT 'test','sample','agent',unixepoch(),revision,250,30,10,'[]','[]','[]' FROM memory_revision",[])?;
    let packet = db.last_insert_rowid();
    assert!(context::acknowledge(&mut db, "other", packet, "agent").is_err());
    assert!(context::acknowledge(&mut db, "test", packet, "other-agent").is_err());
    let before = context::snapshot(&db, "test")?;
    assert!(before["packets"][0]["delivered_at"].is_null());
    paths::revoke_source(&mut db, "test", second)?;
    assert!(paths::evidence(&db, "test", path).is_err());
    assert!(storage::source(&db, "test", second).is_err());
    assert!(context::acknowledge(&mut db, "test", packet, "agent").is_err());
    assert!(!context::snapshot(&db, "test")?.to_string().contains(input));
    Ok(())
}
