//! Recall benchmark over a few thousand synthetic facts.
//!
//! Ignored by default (timing is meaningless in debug builds). Run with:
//! `cargo test -p hespa-memory --release --test recall_bench -- --ignored --nocapture`
//! (`HESPA_BENCH_FACTS=20000` changes the corpus size).

use std::time::Instant;

use hespa_memory::{MemoryStore, RecallQuery};
use hespa_proto::{EpistemicState, RememberFactSpec};

const SUBJECTS: &[&str] = &[
    "user",
    "project",
    "api",
    "database",
    "frontend",
    "backend",
    "ci",
    "deploy",
    "team",
    "Kaffeemaschine",
    "Datenbank",
    "Straßenbahn",
    "Übersetzung",
    "Häuser",
];
const PREDICATES: &[&str] = &[
    "uses",
    "likes",
    "prefers_editor",
    "port",
    "depends_on",
    "owner",
    "language",
    "notes",
    "default_engine",
    "runs_on",
];
const OBJECTS: &[&str] = &[
    "postgres",
    "redis",
    "neovim",
    "rust",
    "typescript",
    "kubernetes",
    "docker",
    "graphql",
    "deployments",
    "running tests nightly",
    "Grüne Tees",
    "schnelle Builds",
    "Büchern",
];

fn synthetic_spec(i: usize) -> RememberFactSpec {
    let subject = format!("{}-{}", SUBJECTS[i % SUBJECTS.len()], i / 97);
    let predicate = PREDICATES[(i / 7) % PREDICATES.len()];
    let object = format!("{} {}", OBJECTS[(i * 13) % OBJECTS.len()], i % 211);
    RememberFactSpec {
        bot_id: None,
        subject,
        predicate: predicate.to_owned(),
        object,
        valid_from: None,
        source_session_id: None,
        source_seq: None,
        epistemic: if i.is_multiple_of(5) {
            EpistemicState::Confirmed
        } else {
            EpistemicState::Inferred
        },
        base_salience: None,
    }
}

#[test]
#[ignore = "benchmark: run in release with --ignored --nocapture"]
fn recall_benchmark() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let n: usize = std::env::var("HESPA_BENCH_FACTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5_000);
    let started = Instant::now();
    for i in 0..n {
        mem.remember(&synthetic_spec(i)).unwrap();
    }
    let insert = started.elapsed();

    let queries = [
        "postgres",
        "redis port",
        "which editor does the user prefer",
        "deploy kubernetes",
        "Kaffeemaschine",
        "grüne tee",
        "running test",
        "Haus",
        "buch",
        "graphql api owner",
    ];
    let rounds = 20;
    let started = Instant::now();
    let mut hits = 0;
    for _ in 0..rounds {
        for q in queries {
            hits += mem
                .recall(&RecallQuery {
                    query: q.to_owned(),
                    bot_id: None,
                    as_of: None,
                    limit: 10,
                })
                .unwrap()
                .len();
        }
    }
    let recall = started.elapsed();
    let per_query = recall / (rounds * queries.len()) as u32;
    println!("facts={n} insert_total={insert:?} recall_per_query={per_query:?} hits={hits}");
}
