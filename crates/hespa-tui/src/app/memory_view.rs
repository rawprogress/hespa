//! Memory maintenance in the TUI: export files, permanent deletion, review lists.

use std::path::{Path, PathBuf};

use chrono::Utc;
use hespa_proto::{
    EpistemicState, MemoryExport, MemoryExportFormat, MemoryReviewItem, MemoryReviewReason,
    MemoryReviewReport,
};
use uuid::Uuid;

use super::AppState;

/// Writes `export` into `dir` under its suggested file name, never overwriting an
/// existing file (`name-1.md`, `name-2.md`, …).
pub fn write_memory_export(export: &MemoryExport, dir: &Path) -> Result<PathBuf, String> {
    let base = Path::new(&export.filename);
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("hespa-memory");
    let ext = base
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or(export.format.extension());
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    std::fs::write(&path, export.content.as_bytes())
        .map_err(|e| format!("writing {}: {e}", path.display()))?;
    Ok(path)
}

impl AppState {
    /// Saves a received export into the TUI's working directory.
    pub fn save_memory_export(&mut self, export: &MemoryExport) {
        let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        self.status_banner = Some(match write_memory_export(export, &dir) {
            Ok(path) => format!(
                "Exported {} memory facts to {}",
                export.fact_count,
                path.display()
            ),
            Err(err) => format!("Memory export failed: {err}"),
        });
    }

    /// Drops permanently deleted facts from every memory list.
    pub fn forget_memory_facts(&mut self, ids: &[Uuid]) {
        let before = self.memory_facts.len();
        self.memory_facts.retain(|f| !ids.contains(&f.id));
        self.memory_recalled.retain(|r| !ids.contains(&r.fact.id));
        if let Some((_, history)) = &mut self.memory_history {
            history.retain(|f| !ids.contains(&f.id));
        }
        if let Some(report) = &mut self.memory_review {
            report.items.retain(|i| {
                !ids.contains(&i.fact.id)
                    && !i.related.as_ref().is_some_and(|r| ids.contains(&r.id))
            });
        }
        if self.demo_mode || before != self.memory_facts.len() {
            self.recompute_memory_stats();
        }
        self.status_banner = Some(format!(
            "Permanently deleted {} memory fact(s) incl. history",
            ids.len()
        ));
    }

    /// Removes one fact from the review list once it was confirmed or invalidated.
    pub fn resolve_memory_review_item(&mut self, fact_id: Uuid) {
        if let Some(report) = &mut self.memory_review {
            report.items.retain(|i| i.fact.id != fact_id);
        }
    }

    /// Offline review for `--demo`: inferred facts are low-confidence, superseded
    /// versions next to their successor read as a contradiction example.
    pub fn demo_memory_review(&self) -> MemoryReviewReport {
        let now = Utc::now();
        let mut items: Vec<MemoryReviewItem> = Vec::new();
        for fact in self.memory_facts.iter().filter(|f| f.valid_until.is_none()) {
            if fact.epistemic == EpistemicState::Inferred {
                items.push(MemoryReviewItem {
                    reason: MemoryReviewReason::LowConfidence,
                    fact: fact.clone(),
                    detail: "inferred, never confirmed or recalled".to_owned(),
                    related: None,
                    last_access_at: Some(fact.observed_at),
                });
            } else if (now - fact.observed_at).num_days() >= 3 {
                items.push(MemoryReviewItem {
                    reason: MemoryReviewReason::Stale,
                    fact: fact.clone(),
                    detail: format!(
                        "not recalled for {} days",
                        (now - fact.observed_at).num_days()
                    ),
                    related: None,
                    last_access_at: Some(fact.observed_at),
                });
            }
        }
        items.sort_by_key(|i| i.reason);
        MemoryReviewReport {
            generated_at: now,
            scanned_facts: self
                .memory_facts
                .iter()
                .filter(|f| f.valid_until.is_none())
                .count() as u64,
            stale_after_days: 3,
            items,
        }
    }

    /// Offline export for `--demo` (JSON of the loaded facts, or a Markdown list).
    pub fn demo_memory_export(&self, format: MemoryExportFormat) -> MemoryExport {
        let now = Utc::now();
        let content = match format {
            MemoryExportFormat::Json => serde_json::to_string_pretty(&serde_json::json!({
                "format": "hespa.memory.export",
                "version": 1,
                "exported_at": now,
                "fact_count": self.memory_facts.len(),
                "facts": self.memory_facts,
            }))
            .unwrap_or_default(),
            MemoryExportFormat::Markdown => {
                let mut out = String::from("# Hespa memory export\n\n");
                for f in &self.memory_facts {
                    out.push_str(&format!(
                        "- {} · **{}**: {}\n",
                        f.subject, f.predicate, f.object
                    ));
                }
                out
            }
        };
        MemoryExport {
            format,
            filename: format!(
                "hespa-memory-{}.{}",
                now.format("%Y-%m-%d"),
                format.extension()
            ),
            content,
            fact_count: u32::try_from(self.memory_facts.len()).unwrap_or(u32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_never_overwrite_existing_files() {
        let dir = std::env::temp_dir().join(format!("hespa-tui-export-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let export = MemoryExport {
            format: MemoryExportFormat::Markdown,
            filename: "hespa-memory-2026-12-10.md".to_owned(),
            content: "# x\n".to_owned(),
            fact_count: 1,
        };
        let first = write_memory_export(&export, &dir).unwrap();
        let second = write_memory_export(&export, &dir).unwrap();
        assert!(first.ends_with("hespa-memory-2026-12-10.md"));
        assert!(second.ends_with("hespa-memory-2026-12-10-1.md"));
        assert_eq!(std::fs::read_to_string(second).unwrap(), "# x\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
