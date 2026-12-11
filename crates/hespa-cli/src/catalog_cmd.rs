//! `hespa library catalog` / `hespa library add <recipe>` (curated MCP & skill catalog)
//! and `hespa job recipes` / `hespa job from-recipe` (onboarding recipe gallery).

use anyhow::{Context, Result, bail};
use hespa_proto::{CatalogEntry, ClientFrame, GalleryEntry, GalleryRecipe, Job, ServerFrame};
use uuid::Uuid;

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};

/// Fetches the daemon-evaluated catalog and gallery.
pub async fn fetch_catalog(ws: &mut WsStream) -> Result<(Vec<CatalogEntry>, Vec<GalleryEntry>)> {
    send_frame(ws, &ClientFrame::ListCatalog).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Catalog { entries, gallery } => return Ok((entries, gallery)),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// Adds one catalog recipe through the daemon and returns its refreshed entry.
pub async fn add_catalog_recipe(ws: &mut WsStream, recipe_id: &str) -> Result<CatalogEntry> {
    let id = recipe_id.trim().to_ascii_lowercase();
    if hespa_proto::find_catalog_recipe(&id).is_none() {
        let known: Vec<String> = hespa_proto::builtin_catalog()
            .into_iter()
            .map(|r| r.id)
            .collect();
        bail!(
            "unknown catalog recipe `{recipe_id}` — available: {}",
            known.join(", ")
        );
    }
    send_frame(
        ws,
        &ClientFrame::AddCatalogRecipe {
            recipe_id: id.clone(),
        },
    )
    .await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Catalog { entries, .. } => {
                return entries
                    .into_iter()
                    .find(|e| e.recipe.id == id)
                    .with_context(|| format!("daemon did not report recipe `{id}`"));
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// One status word for a catalog entry.
pub fn catalog_status(entry: &CatalogEntry) -> &'static str {
    if entry.installed {
        "added"
    } else if entry.available {
        "ready"
    } else {
        "missing"
    }
}

/// Human-readable catalog table with requirement details.
pub fn format_catalog(entries: &[CatalogEntry]) -> String {
    let mut out = String::new();
    for e in entries {
        let r = &e.recipe;
        out.push_str(&format!(
            "{:<16} {:<7} {:<5} {:<10} {}\n",
            r.id,
            catalog_status(e),
            r.kind.as_str(),
            r.category,
            r.description
        ));
        if !e.missing_bins.is_empty() {
            out.push_str(&format!(
                "{:<16} missing binaries: {} — {}\n",
                "",
                e.missing_bins.join(", "),
                r.install_hint
            ));
        }
        if !e.missing_env.is_empty() {
            out.push_str(&format!(
                "{:<16} missing env: {} — {}\n",
                "",
                e.missing_env.join(", "),
                r.setup_hint
            ));
        }
    }
    out.push_str("\nAdd one with `hespa library add <id>`, then assign it with `hespa library assign --bot <bot> --item <id>`.\n");
    out
}

/// Message printed after adding a recipe.
pub fn format_added(entry: &CatalogEntry, already_installed: bool) -> String {
    let r = &entry.recipe;
    let verb = if already_installed {
        "is already in the library (kept)"
    } else {
        "was added to the library"
    };
    let mut out = format!(
        "`{}` ({}) {verb}. Assign it: hespa library assign --bot <bot> --item {}\n",
        r.id, r.name, r.id
    );
    if !entry.missing_bins.is_empty() {
        out.push_str(&format!(
            "  Missing binaries on the daemon host: {} — {}\n",
            entry.missing_bins.join(", "),
            r.install_hint
        ));
    }
    if !entry.missing_env.is_empty() {
        out.push_str(&format!(
            "  Set these for the daemon (e.g. in your shell profile or service env), then restart it: {}\n  {}\n",
            entry.missing_env.join(", "),
            r.setup_hint
        ));
    }
    out.push_str(&format!("  Docs: {}\n", r.homepage));
    out
}

pub async fn run_library_catalog(url: &str, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let (entries, _) = fetch_catalog(&mut ws).await?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else {
        print!("{}", format_catalog(&entries));
    }
    Ok(())
}

pub async fn run_library_add_recipe(url: &str, recipe: &str, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let id = recipe.trim().to_ascii_lowercase();
    let (before, _) = fetch_catalog(&mut ws).await?;
    let already = before.iter().any(|e| e.recipe.id == id && e.installed);
    let entry = add_catalog_recipe(&mut ws, recipe).await?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&entry)?);
    } else {
        print!("{}", format_added(&entry, already));
    }
    Ok(())
}

/// Human-readable gallery list.
pub fn format_gallery(entries: &[GalleryEntry]) -> String {
    let mut out = String::new();
    for e in entries {
        let r = &e.recipe;
        let status = if e.available { "ready" } else { "missing" };
        out.push_str(&format!(
            "{:<20} {:<7} {:<38} {}\n",
            r.id, status, r.schedule_label, r.description
        ));
        if !e.missing_bins.is_empty() {
            out.push_str(&format!(
                "{:<20} needs on the daemon host: {}\n",
                "",
                e.missing_bins.join(", ")
            ));
        }
    }
    out.push_str("\nCreate one with `hespa job from-recipe <id> --bot <bot>`.\n");
    out
}

/// Creates the routine for `recipe` on `bot_id` and waits for the daemon's confirmation.
/// Creates the routine for `recipe` on `bot_id`, or returns the existing one (same bot and
/// name) with `false`.
pub async fn apply_gallery_recipe(
    ws: &mut WsStream,
    recipe: &GalleryRecipe,
    bot_id: Uuid,
) -> Result<(Job, bool)> {
    send_frame(
        ws,
        &ClientFrame::ListJobs {
            bot_id: Some(bot_id),
        },
    )
    .await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Jobs { jobs } => {
                if let Some(job) = jobs
                    .into_iter()
                    .find(|j| j.bot_id == bot_id && j.name == recipe.id)
                {
                    return Ok((job, false));
                }
                break;
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
    send_frame(
        ws,
        &ClientFrame::CreateJob {
            spec: recipe.job_spec(bot_id),
        },
    )
    .await?;
    loop {
        match crate::client::recv_matching(ws, |f| matches!(f, ServerFrame::JobUpdated { .. }))
            .await?
        {
            ServerFrame::JobUpdated { job } if job.name == recipe.id && job.bot_id == bot_id => {
                return Ok((job, true));
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// One-line confirmation for a created routine (plus webhook details when relevant).
pub fn format_created_job(job: &Job, bot_name: &str, created: bool) -> String {
    let verb = if created {
        "Created routine"
    } else {
        "Kept existing routine"
    };
    let mut out = format!(
        "{verb} `{}` for `{bot_name}` (id={}, {} {})\n",
        job.name,
        job.id,
        job.kind.as_str(),
        job.spec
    );
    if let Some(secret) = &job.webhook_secret {
        out.push_str(&format!(
            "  Webhook endpoint: POST <daemon-url>/hooks/{}  (Authorization: Bearer {secret})\n",
            job.id
        ));
    }
    out
}

pub async fn run_job_recipes(url: &str, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let (_, gallery) = fetch_catalog(&mut ws).await?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&gallery)?);
    } else {
        print!("{}", format_gallery(&gallery));
    }
    Ok(())
}

pub async fn run_job_from_recipe(
    url: &str,
    recipe_id: &str,
    bot: &str,
    json_output: bool,
) -> Result<()> {
    let recipe = hespa_proto::find_gallery_recipe(recipe_id).with_context(|| {
        let known: Vec<String> = hespa_proto::builtin_gallery()
            .into_iter()
            .map(|r| r.id)
            .collect();
        format!(
            "unknown recipe `{recipe_id}` — available: {}",
            known.join(", ")
        )
    })?;
    let mut ws = connect_and_hello(url).await?;
    let bot_obj = crate::client::find_bot_by_name(&mut ws, bot).await?;
    let (job, created) = apply_gallery_recipe(&mut ws, &recipe, bot_obj.id).await?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&job)?);
    } else {
        print!("{}", format_created_job(&job, &bot_obj.name, created));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_formatting_shows_status_hints_and_next_step() {
        let entries: Vec<CatalogEntry> = hespa_proto::builtin_catalog()
            .into_iter()
            .map(|r| {
                let installed = r.id == "playwright";
                hespa_proto::evaluate_catalog_recipe(
                    r,
                    &|b| b == "npx",
                    &|_| false,
                    &if installed {
                        vec!["playwright".to_owned()]
                    } else {
                        Vec::new()
                    },
                )
            })
            .collect();
        let text = format_catalog(&entries);
        assert!(text.contains("playwright       added"));
        assert!(text.contains("github           missing"));
        assert!(text.contains("missing binaries: docker"));
        assert!(text.contains("missing env: GITHUB_PERSONAL_ACCESS_TOKEN"));
        assert!(text.contains("hespa library add <id>"));

        let github = entries
            .iter()
            .find(|e| e.recipe.id == "github")
            .expect("github");
        let added = format_added(github, false);
        assert!(added.contains("`github` (GitHub) was added to the library"));
        assert!(format_added(github, true).contains("already in the library (kept)"));
        assert!(added.contains("GITHUB_PERSONAL_ACCESS_TOKEN"));
        assert!(added.contains("Docs: https://github.com/github/github-mcp-server"));
    }

    #[test]
    fn gallery_formatting_lists_every_recipe() {
        let gallery: Vec<GalleryEntry> = hespa_proto::builtin_gallery()
            .into_iter()
            .map(|r| hespa_proto::evaluate_gallery_recipe(r, &|b| b != "gh"))
            .collect();
        let text = format_gallery(&gallery);
        for id in [
            "morning-briefing",
            "ci-triage",
            "dependency-audit",
            "pr-review",
            "home-server-checks",
        ] {
            assert!(text.contains(id), "missing {id}");
        }
        assert!(text.contains("needs on the daemon host: gh"));
    }
}
