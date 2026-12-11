use super::*;

#[derive(Debug, Subcommand)]
pub enum LibraryAction {
    List,
    /// Curated catalog of well-known MCP servers and skills with availability on the
    /// daemon host (`requires` binaries / environment variables, install hints).
    Catalog,
    /// Add a curated catalog recipe (`hespa library add github`) or a custom item
    /// (`--kind mcp --name <name> --file <path>`).
    Add {
        /// Catalog recipe id (see `hespa library catalog`). Omit to add a custom item.
        #[arg(value_name = "RECIPE", conflicts_with_all = ["kind", "name", "file"])]
        recipe: Option<String>,
        #[arg(long, value_enum, requires_all = ["name", "file"])]
        kind: Option<CliLibraryKind>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long)]
        file: Option<PathBuf>,
    },
    Delete {
        id: Uuid,
    },
    Assign {
        #[arg(long)]
        bot: String,
        #[arg(long)]
        item: String,
        #[arg(long)]
        remove: bool,
    },
    /// Install a portable `agentskills.io` `SKILL.md` from an HTTPS URL or Git repo.
    Install {
        /// HTTPS `SKILL.md` URL or Git repository. Uses its own argument id so it never
        /// collides with the global `--url` (daemon WebSocket URL) option.
        #[arg(id = "source_url", value_name = "URL")]
        url: String,

        /// Optional supply-chain pin: the full 64-hex SHA-256 of a raw `SKILL.md`, or the full
        /// 40-hex Git commit id of a repository. Abbreviated pins are rejected.
        #[arg(long)]
        sha: Option<String>,
    },
    /// Curate a library item (pin/unpin or archive/unarchive).
    Curate {
        id: Uuid,

        #[arg(long, conflicts_with = "unpin")]
        pin: bool,

        #[arg(long, conflicts_with = "pin")]
        unpin: bool,

        #[arg(long, conflicts_with = "unarchive")]
        archive: bool,

        #[arg(long, conflicts_with = "archive")]
        unarchive: bool,
    },
}

pub async fn run_library_command(
    url: &str,
    action: LibraryAction,
    json_output: bool,
) -> Result<()> {
    match &action {
        LibraryAction::Catalog => {
            return crate::catalog_cmd::run_library_catalog(url, json_output).await;
        }
        LibraryAction::Add {
            recipe: Some(recipe),
            ..
        } => {
            return crate::catalog_cmd::run_library_add_recipe(url, recipe, json_output).await;
        }
        _ => {}
    }
    let mut ws = connect_and_hello(url).await?;
    match action {
        LibraryAction::Catalog => {}
        LibraryAction::List => {
            send_frame(&mut ws, &ClientFrame::ListLibrary).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Library { items } => {
                    if items.is_empty() {
                        println!("Library is empty.");
                    } else {
                        for item in items {
                            println!(
                                "{} {:<6} {:<20} {}",
                                item.id,
                                item.kind.as_str(),
                                item.name,
                                item.description
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Add {
            kind,
            name,
            description,
            file,
            ..
        } => {
            let (Some(kind), Some(name), Some(file)) = (kind, name, file) else {
                bail!(
                    "give a catalog recipe (`hespa library add github`, see `hespa library catalog`) \
                     or a custom item with --kind, --name and --file"
                );
            };
            let content = fs::read_to_string(&file)
                .with_context(|| format!("failed reading {}", file.display()))?;
            send_frame(
                &mut ws,
                &ClientFrame::CreateLibraryItem {
                    spec: CreateLibraryItemSpec {
                        kind: kind.into(),
                        name: name.clone(),
                        description,
                        content,
                    },
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Library { items } => {
                    println!("Saved library item `{name}` ({} total items).", items.len());
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Delete { id } => {
            send_frame(&mut ws, &ClientFrame::DeleteLibraryItem { item_id: id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Library { .. } => println!("Deleted library item {id}."),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Assign { bot, item, remove } => {
            let bot_obj = find_bot_by_name(&mut ws, &bot).await?;
            send_frame(&mut ws, &ClientFrame::ListLibrary).await?;
            let items = match recv_frame(&mut ws).await? {
                ServerFrame::Library { items } => items,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };
            let found = items
                .into_iter()
                .find(|i| i.name == item || i.id.to_string() == item)
                .with_context(|| format!("library item `{item}` not found"))?;
            send_frame(
                &mut ws,
                &ClientFrame::AssignLibraryItem {
                    bot_id: bot_obj.id,
                    item_id: found.id,
                    assigned: !remove,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::BotLibrary { item_ids, .. } => {
                    println!(
                        "{} `{}` for bot `{}` ({} assigned items synced).",
                        if remove { "Unassigned" } else { "Assigned" },
                        found.name,
                        bot_obj.name,
                        item_ids.len()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Install { url, sha } => {
            send_frame(
                &mut ws,
                &ClientFrame::InstallLibrarySkill {
                    source_url: url.clone(),
                    pinned_sha: sha,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Library { items } => {
                        println!(
                            "Installed skill from `{url}` ({} total library items).",
                            items.len()
                        );
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        LibraryAction::Curate {
            id,
            pin,
            unpin,
            archive,
            unarchive,
        } => {
            let pinned = if pin {
                Some(true)
            } else if unpin {
                Some(false)
            } else {
                None
            };
            let archived = if archive {
                Some(true)
            } else if unarchive {
                Some(false)
            } else {
                None
            };
            if pinned.is_none() && archived.is_none() {
                bail!("specify at least one of --pin, --unpin, --archive, or --unarchive");
            }
            send_frame(
                &mut ws,
                &ClientFrame::CurateLibraryItem {
                    item_id: id,
                    pinned,
                    archived,
                },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::LibraryMeta { .. })
                })
                .await?
                {
                    ServerFrame::LibraryMeta { items } => {
                        if let Some(meta) = items.into_iter().find(|m| m.item_id == id) {
                            println!(
                                "Updated library item {id}: pinned={}, archived={}, eligible={}.",
                                meta.pinned, meta.archived, meta.eligible
                            );
                        } else {
                            println!("Updated curation state for library item {id}.");
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
