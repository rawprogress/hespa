//! Curated MCP/skill catalog (Library → `c`, `/catalog`) and the onboarding recipe
//! gallery (`/recipes`, shown after the first bot is created).

use chrono::Utc;
use hespa_proto::{
    CatalogEntry, CreateJobSpec, GalleryEntry, Job, LibraryItem, builtin_catalog, builtin_gallery,
    evaluate_catalog_recipe, evaluate_gallery_recipe,
};
use uuid::Uuid;

use super::{AppState, Modal};

/// Binaries treated as present when demo mode evaluates the catalog (deterministic).
const DEMO_BINS: &[&str] = &["npx", "git", "df", "gh", "docker"];

impl AppState {
    /// Catalog rows to show: the daemon's evaluated list, or (demo mode / not yet
    /// loaded) the built-in list evaluated against a fixed demo host.
    pub fn catalog_view(&self) -> Vec<CatalogEntry> {
        if !self.catalog_entries.is_empty() {
            return self.catalog_entries.clone();
        }
        let names: Vec<String> = self.library_items.iter().map(|i| i.name.clone()).collect();
        let demo = self.demo_mode;
        builtin_catalog()
            .into_iter()
            .map(|r| {
                evaluate_catalog_recipe(
                    r,
                    &|b| demo && DEMO_BINS.contains(&b),
                    &|e| demo && e == "GITHUB_PERSONAL_ACCESS_TOKEN",
                    &names,
                )
            })
            .collect()
    }

    /// Gallery rows to show: the daemon's evaluated list, or the built-in list.
    pub fn gallery_view(&self) -> Vec<GalleryEntry> {
        if !self.gallery_entries.is_empty() {
            return self.gallery_entries.clone();
        }
        let demo = self.demo_mode;
        builtin_gallery()
            .into_iter()
            .map(|r| evaluate_gallery_recipe(r, &|b| demo && DEMO_BINS.contains(&b)))
            .collect()
    }

    /// Opens the recipe gallery for `bot_name` (`None` = the active bot).
    pub fn open_recipe_gallery(&mut self, bot_name: Option<String>) {
        let len = self.gallery_view().len();
        self.modal = Modal::RecipeGallery {
            bot_name,
            selected: 0,
            picked: vec![false; len],
        };
    }

    /// Resolves the bot a gallery pick applies to.
    /// True when `bot_id` already has the routine created from `recipe_id`.
    pub fn has_recipe_job(&self, bot_id: Uuid, recipe_id: &str) -> bool {
        self.jobs
            .iter()
            .any(|j| j.bot_id == bot_id && j.name == recipe_id)
    }

    pub fn gallery_target_bot(&self, bot_name: Option<&str>) -> Option<(Uuid, String)> {
        match bot_name {
            Some(name) => self
                .bots
                .iter()
                .find(|b| b.name == name)
                .map(|b| (b.id, b.name.clone())),
            None => self.active_bot().map(|b| (b.id, b.name.clone())),
        }
    }

    /// Records a catalog recipe as a local library item (demo mode only).
    pub fn add_demo_catalog_item(&mut self, entry: &CatalogEntry) {
        if self
            .library_items
            .iter()
            .any(|i| i.name.eq_ignore_ascii_case(&entry.recipe.id))
        {
            return;
        }
        self.library_items.push(LibraryItem {
            id: Uuid::new_v4(),
            kind: entry.recipe.kind,
            name: entry.recipe.id.clone(),
            description: entry.recipe.description.clone(),
            content: entry.recipe.content.clone(),
            created_at: Utc::now(),
        });
        for e in &mut self.catalog_entries {
            if e.recipe.id == entry.recipe.id {
                e.installed = true;
            }
        }
    }

    /// Records a gallery job locally (demo mode only).
    pub fn add_demo_job(&mut self, spec: CreateJobSpec) {
        let now = Utc::now();
        self.jobs.push(Job {
            id: Uuid::new_v4(),
            bot_id: spec.bot_id,
            name: spec.name,
            kind: spec.kind,
            spec: spec.spec,
            prompt: spec.prompt,
            target: spec.target,
            active_hours: spec.active_hours,
            idle_only: spec.idle_only,
            pre_check_cmd: spec.pre_check_cmd,
            quota_policy: spec.quota_policy,
            action: spec.action,
            delivery: spec.delivery,
            use_local_tz: spec.use_local_tz,
            timezone: spec.timezone,
            deliver_to: spec.deliver_to,
            enabled: true,
            webhook_secret: None,
            next_run_at: None,
            last_run_at: None,
            created_at: now,
        });
    }
}
