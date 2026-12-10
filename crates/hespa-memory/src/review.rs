//! Memory review: contradicting, low-confidence and stale current facts.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use hespa_proto::{
    EpistemicState, MemoryFact, MemoryReviewItem, MemoryReviewReason, MemoryReviewReport,
};
use uuid::Uuid;

use crate::{Cardinality, predicate_key, text};

/// An inferred fact this old that was never confirmed or recalled is low-confidence.
const LOW_CONFIDENCE_AFTER_DAYS: i64 = 7;

/// Predicate pairs that contradict each other for the same subject and object.
const OPPOSITE_PREDICATES: &[(&str, &str)] = &[
    ("likes", "dislikes"),
    ("loves", "hates"),
    ("uses", "avoids"),
    ("prefers", "avoids"),
    ("supports", "opposes"),
    ("is", "is_not"),
];

fn triple(fact: &MemoryFact) -> String {
    format!("{} {} {}", fact.subject, fact.predicate, fact.object)
}

fn scope_note(a: &MemoryFact, b: &MemoryFact) -> &'static str {
    match (a.bot_id.is_some(), b.bot_id.is_some()) {
        (false, false) => "both global",
        (true, true) if a.bot_id == b.bot_id => "same bot",
        (true, true) => "different bots",
        _ => "global vs bot-scoped",
    }
}

pub(crate) fn build_report(
    facts: &[MemoryFact],
    cardinalities: &HashMap<String, Cardinality>,
    last_access: &HashMap<Uuid, DateTime<Utc>>,
    now: DateTime<Utc>,
    stale_after_days: u32,
    max_per_reason: usize,
) -> MemoryReviewReport {
    let mut flagged: HashSet<Uuid> = HashSet::new();
    let mut contradictions: Vec<MemoryReviewItem> = Vec::new();

    // 1a. Single-valued predicates holding different objects at once (across scopes, or
    //     after a predicate was switched from `many` to `one`).
    let mut groups: HashMap<(String, String), Vec<&MemoryFact>> = HashMap::new();
    for fact in facts {
        let pkey = predicate_key(&fact.predicate);
        if cardinalities
            .get(&pkey)
            .copied()
            .unwrap_or(Cardinality::One)
            == Cardinality::One
        {
            groups
                .entry((text::fold_key(&fact.subject), pkey))
                .or_default()
                .push(fact);
        }
    }
    let mut group_keys: Vec<&(String, String)> = groups.keys().collect();
    group_keys.sort();
    for key in group_keys {
        let Some(group) = groups.get(key) else {
            continue;
        };
        let Some(newest) = group.iter().max_by_key(|f| (f.observed_at, f.id)) else {
            continue;
        };
        let newest_object = text::fold_key(&newest.object);
        for older in group.iter().filter(|f| f.id != newest.id) {
            if text::fold_key(&older.object) == newest_object {
                continue;
            }
            flagged.insert(older.id);
            flagged.insert(newest.id);
            contradictions.push(MemoryReviewItem {
                reason: MemoryReviewReason::Contradiction,
                fact: (*older).clone(),
                detail: format!(
                    "contradicts `{}` ({})",
                    triple(newest),
                    scope_note(older, newest)
                ),
                related: Some((*newest).clone()),
                last_access_at: last_access.get(&older.id).copied(),
            });
        }
    }

    // 1b. Opposite predicates for the same subject and object (`likes` vs `dislikes`).
    let mut by_triple: HashMap<(String, String, String), Vec<&MemoryFact>> = HashMap::new();
    for fact in facts {
        by_triple
            .entry((
                text::fold_key(&fact.subject),
                predicate_key(&fact.predicate),
                text::fold_key(&fact.object),
            ))
            .or_default()
            .push(fact);
    }
    for fact in facts {
        let pkey = predicate_key(&fact.predicate);
        let Some((_, opposite)) = OPPOSITE_PREDICATES.iter().find(|(p, _)| *p == pkey) else {
            continue;
        };
        let key = (
            text::fold_key(&fact.subject),
            (*opposite).to_owned(),
            text::fold_key(&fact.object),
        );
        for other in by_triple.get(&key).into_iter().flatten() {
            flagged.insert(fact.id);
            flagged.insert(other.id);
            contradictions.push(MemoryReviewItem {
                reason: MemoryReviewReason::Contradiction,
                fact: fact.clone(),
                detail: format!(
                    "contradicts `{}` ({})",
                    triple(other),
                    scope_note(fact, other)
                ),
                related: Some((*other).clone()),
                last_access_at: last_access.get(&fact.id).copied(),
            });
        }
    }
    contradictions.truncate(max_per_reason);

    // 2. Inferred facts nobody confirmed or recalled since they were written.
    let mut low_confidence: Vec<MemoryReviewItem> = facts
        .iter()
        .filter(|f| !flagged.contains(&f.id))
        .filter(|f| f.epistemic == EpistemicState::Inferred && f.access_count <= 1)
        .filter_map(|f| {
            let days = (now - f.observed_at).num_days();
            (days >= LOW_CONFIDENCE_AFTER_DAYS).then(|| MemoryReviewItem {
                reason: MemoryReviewReason::LowConfidence,
                fact: f.clone(),
                detail: format!("inferred {days} days ago, never confirmed or recalled"),
                related: None,
                last_access_at: last_access.get(&f.id).copied(),
            })
        })
        .collect();
    low_confidence.sort_by_key(|i| (i.fact.observed_at, i.fact.id));
    for item in &low_confidence {
        flagged.insert(item.fact.id);
    }
    low_confidence.truncate(max_per_reason);

    // 3. Facts not recalled for `stale_after_days`.
    let mut stale: Vec<MemoryReviewItem> = Vec::new();
    if stale_after_days > 0 {
        for fact in facts.iter().filter(|f| !flagged.contains(&f.id)) {
            let last = last_access
                .get(&fact.id)
                .copied()
                .unwrap_or(fact.observed_at);
            let days = (now - last).num_days();
            if days >= i64::from(stale_after_days) {
                stale.push(MemoryReviewItem {
                    reason: MemoryReviewReason::Stale,
                    fact: fact.clone(),
                    detail: format!("not recalled for {days} days"),
                    related: None,
                    last_access_at: Some(last),
                });
            }
        }
    }
    stale.sort_by_key(|i| (i.last_access_at, i.fact.id));
    stale.truncate(max_per_reason);

    let mut items = contradictions;
    items.extend(low_confidence);
    items.extend(stale);
    MemoryReviewReport {
        generated_at: now,
        scanned_facts: u64::try_from(facts.len()).unwrap_or(u64::MAX),
        stale_after_days,
        items,
    }
}
