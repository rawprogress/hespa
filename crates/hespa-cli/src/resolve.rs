//! Session references for CLI arguments.
//!
//! Every CLI argument that names a session accepts a *session reference* instead of a
//! bare UUID. A reference is resolved against the daemon's bots and sessions in this
//! order (the first rule that matches anything wins; several matches within one rule
//! are an ambiguity error):
//!
//! 1. a full session UUID, or a full bot UUID (that bot's Main session);
//! 2. `bot/title`: a bot name (case-insensitive) followed by a session title
//!    (case-insensitive) or a unique session id prefix of that bot;
//! 3. a bot name (case-insensitive): that bot's Main session;
//! 4. an exact session title (case-insensitive);
//! 5. a unique session id prefix like a git short SHA (hex, at least
//!    [`MIN_PREFIX_LEN`] characters, hyphens optional, case-insensitive).

use std::fmt;

use anyhow::{Result, bail};
use hespa_proto::{Bot, ClientFrame, ServerFrame, Session, SessionKind};
use uuid::Uuid;

use crate::client::{WsStream, recv_frame, send_frame};

/// Shortest accepted session id prefix.
pub const MIN_PREFIX_LEN: usize = 4;

/// Most candidates listed in an ambiguity error.
const MAX_LISTED_CANDIDATES: usize = 10;

/// Clap help text shared by every session argument.
pub const SESSION_REF_HELP: &str = "Session UUID, unique id prefix, title or bot name";

/// A session reference resolved to its bot and session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSession {
    pub bot: Bot,
    pub session: Session,
}

/// Why a session reference could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// Empty or whitespace-only reference.
    Empty,
    /// Nothing matched the reference.
    NotFound(String),
    /// A bot matched but it has no Main session.
    NoMainSession(String),
    /// Several sessions matched; lists `(short id, bot name, title, archived)`.
    Ambiguous {
        reference: String,
        candidates: Vec<Candidate>,
    },
}

/// One candidate listed in an ambiguity error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub short_id: String,
    pub bot: String,
    pub title: String,
    pub archived: bool,
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty session reference"),
            Self::NotFound(reference) => write!(
                f,
                "no session matches `{reference}` (use a session UUID, a unique id prefix of at \
                 least {MIN_PREFIX_LEN} hex characters, a title, `bot/title` or a bot name; \
                 list sessions with `hespa session list <bot>`)"
            ),
            Self::NoMainSession(bot) => write!(f, "bot `{bot}` has no Main session"),
            Self::Ambiguous {
                reference,
                candidates,
            } => {
                write!(
                    f,
                    "session reference `{reference}` is ambiguous ({} matches):",
                    candidates.len()
                )?;
                for c in candidates.iter().take(MAX_LISTED_CANDIDATES) {
                    let archived = if c.archived { "  [archived]" } else { "" };
                    write!(f, "\n  {}  {}  {}{archived}", c.short_id, c.bot, c.title)?;
                }
                if candidates.len() > MAX_LISTED_CANDIDATES {
                    write!(
                        f,
                        "\n  … and {} more",
                        candidates.len() - MAX_LISTED_CANDIDATES
                    )?;
                }
                write!(f, "\nuse a longer id prefix or `bot/title`")
            }
        }
    }
}

impl std::error::Error for ResolveError {}

/// Short (8 hex characters) display form of a session id.
pub fn short_id(id: Uuid) -> String {
    id.simple().to_string().chars().take(8).collect()
}

/// Normalizes a possible id prefix: lowercase hex without hyphens, or `None` when the
/// input is not hex or shorter than [`MIN_PREFIX_LEN`].
pub(crate) fn normalize_prefix(input: &str) -> Option<String> {
    let cleaned: String = input
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (cleaned.len() >= MIN_PREFIX_LEN
        && cleaned.len() <= 32
        && cleaned.chars().all(|c| c.is_ascii_hexdigit()))
    .then_some(cleaned)
}

fn main_session(bot: &Bot, sessions: &[Session]) -> Result<ResolvedSession, ResolveError> {
    sessions
        .iter()
        .find(|s| s.kind == SessionKind::Main)
        .map(|s| ResolvedSession {
            bot: bot.clone(),
            session: s.clone(),
        })
        .ok_or_else(|| ResolveError::NoMainSession(bot.name.clone()))
}

/// Single match → resolved; several → ambiguity error; none → `Ok(None)`.
fn pick(
    reference: &str,
    matches: Vec<(&Bot, &Session)>,
) -> Result<Option<ResolvedSession>, ResolveError> {
    match matches.as_slice() {
        [] => Ok(None),
        [(bot, session)] => Ok(Some(ResolvedSession {
            bot: (*bot).clone(),
            session: (*session).clone(),
        })),
        _ => Err(ResolveError::Ambiguous {
            reference: reference.to_owned(),
            candidates: matches
                .iter()
                .map(|(bot, s)| Candidate {
                    short_id: short_id(s.id),
                    bot: bot.name.clone(),
                    title: s.title.clone(),
                    archived: s.archived,
                })
                .collect(),
        }),
    }
}

fn title_or_prefix_matches<'a>(
    bot: &'a Bot,
    sessions: &'a [Session],
    needle: &str,
) -> Vec<(&'a Bot, &'a Session)> {
    let by_title: Vec<_> = sessions
        .iter()
        .filter(|s| s.title.eq_ignore_ascii_case(needle))
        .map(|s| (bot, s))
        .collect();
    if !by_title.is_empty() {
        return by_title;
    }
    let Some(prefix) = normalize_prefix(needle) else {
        return Vec::new();
    };
    sessions
        .iter()
        .filter(|s| s.id.simple().to_string().starts_with(&prefix))
        .map(|s| (bot, s))
        .collect()
}

/// Resolves `reference` against a catalog of bots and their sessions (archived ones
/// included). See the module docs for the matching rules.
pub fn resolve_session_ref(
    reference: &str,
    catalog: &[(Bot, Vec<Session>)],
) -> Result<ResolvedSession, ResolveError> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err(ResolveError::Empty);
    }

    // 1. Full UUID: a session id, else a bot id (→ Main session).
    if let Ok(id) = Uuid::parse_str(reference) {
        for (bot, sessions) in catalog {
            if let Some(session) = sessions.iter().find(|s| s.id == id) {
                return Ok(ResolvedSession {
                    bot: bot.clone(),
                    session: session.clone(),
                });
            }
        }
        if let Some((bot, sessions)) = catalog.iter().find(|(b, _)| b.id == id) {
            return main_session(bot, sessions);
        }
        return Err(ResolveError::NotFound(reference.to_owned()));
    }

    // 2. `bot/title` or `bot/id-prefix`.
    if let Some((bot_part, rest)) = reference.split_once('/')
        && let Some((bot, sessions)) = catalog
            .iter()
            .find(|(b, _)| b.name.eq_ignore_ascii_case(bot_part.trim()))
    {
        let rest = rest.trim();
        if rest.is_empty() {
            return main_session(bot, sessions);
        }
        if let Some(found) = pick(reference, title_or_prefix_matches(bot, sessions, rest))? {
            return Ok(found);
        }
        // A title may itself contain `/`: fall through to the global title rule.
    }

    // 3. Bot name → Main session (exact case first, so differently-cased twins stay usable).
    if let Some((bot, sessions)) = catalog
        .iter()
        .find(|(b, _)| b.name == reference)
        .or_else(|| {
            catalog
                .iter()
                .find(|(b, _)| b.name.eq_ignore_ascii_case(reference))
        })
    {
        return main_session(bot, sessions);
    }

    // 4. Exact session title (case-insensitive) across all bots.
    let by_title: Vec<_> = catalog
        .iter()
        .flat_map(|(bot, sessions)| {
            sessions
                .iter()
                .filter(|s| s.title.eq_ignore_ascii_case(reference))
                .map(move |s| (bot, s))
        })
        .collect();
    if let Some(found) = pick(reference, by_title)? {
        return Ok(found);
    }

    // 5. Unique session id prefix.
    if let Some(prefix) = normalize_prefix(reference) {
        let by_prefix: Vec<_> = catalog
            .iter()
            .flat_map(|(bot, sessions)| {
                sessions
                    .iter()
                    .filter(|s| s.id.simple().to_string().starts_with(&prefix))
                    .map(move |s| (bot, s))
            })
            .collect();
        if let Some(found) = pick(reference, by_prefix)? {
            return Ok(found);
        }
    }

    Err(ResolveError::NotFound(reference.to_owned()))
}

/// Waits for the reply to a request, skipping unrelated pushes (session events,
/// broadcasts) that may interleave on the same connection.
async fn recv_bots(ws: &mut WsStream) -> Result<Vec<Bot>> {
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Bots { bots } => return Ok(bots),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

async fn recv_sessions(ws: &mut WsStream, bot_id: Uuid) -> Result<Vec<Session>> {
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Sessions {
                bot_id: reply_bot,
                sessions,
            } if reply_bot == bot_id => return Ok(sessions),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// Lists all bots with their sessions (archived included) through the daemon.
pub async fn load_catalog(ws: &mut WsStream) -> Result<Vec<(Bot, Vec<Session>)>> {
    send_frame(ws, &ClientFrame::ListBots).await?;
    let bots = recv_bots(ws).await?;
    let mut catalog = Vec::with_capacity(bots.len());
    for bot in bots {
        send_frame(ws, &ClientFrame::ListSessions { bot_id: bot.id }).await?;
        let sessions = recv_sessions(ws, bot.id).await?;
        catalog.push((bot, sessions));
    }
    Ok(catalog)
}

/// Resolves a session reference through the daemon (see [`resolve_session_ref`]).
pub async fn resolve_session(ws: &mut WsStream, reference: &str) -> Result<ResolvedSession> {
    let catalog = load_catalog(ws).await?;
    Ok(resolve_session_ref(reference, &catalog)?)
}

/// Resolves a session reference among the sessions of one bot only (`hespa send <bot>
/// --session <ref>`).
pub async fn resolve_bot_session(
    ws: &mut WsStream,
    bot: &Bot,
    reference: &str,
) -> Result<ResolvedSession> {
    send_frame(ws, &ClientFrame::ListSessions { bot_id: bot.id }).await?;
    let sessions = recv_sessions(ws, bot.id).await?;
    let catalog = [(bot.clone(), sessions)];
    resolve_session_ref(reference, &catalog).map_err(|err| match err {
        ResolveError::NotFound(r) => {
            anyhow::anyhow!("no session of bot `{}` matches `{r}`", bot.name)
        }
        other => other.into(),
    })
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use hespa_proto::{AuthMode, EngineKind, PermissionMode, ReasoningEffort, SessionStatus};

    use super::*;

    fn bot(name: &str, id: &str) -> Result<Bot> {
        Ok(Bot {
            id: Uuid::parse_str(id)?,
            name: name.to_owned(),
            engine: EngineKind::ClaudeCode,
            model: None,
            effort: ReasoningEffort::default(),
            auth_mode: AuthMode::default(),
            workspace_path: "/tmp/ws".to_owned(),
            persona: String::new(),
            permissions: PermissionMode::default(),
            acp: None,
            created_at: Utc::now(),
            isolated_profile: None,
        })
    }

    fn session(bot: &Bot, id: &str, kind: SessionKind, title: &str) -> Result<Session> {
        Ok(Session {
            id: Uuid::parse_str(id)?,
            bot_id: bot.id,
            kind,
            engine_session_id: Uuid::nil(),
            title: title.to_owned(),
            status: SessionStatus::Idle,
            parent_id: None,
            worktree_path: None,
            unread_count: 0,
            parked: None,
            last_seq: 0,
            pinned: false,
            archived: false,
            context: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
    }

    const CODER: &str = "b0000000-0000-4000-8000-000000000001";
    const REVIEWER: &str = "b0000000-0000-4000-8000-000000000002";
    const CODER_MAIN: &str = "1a2b3c4d-0000-4000-8000-000000000001";
    const CODER_REFACTOR: &str = "1a2b9999-0000-4000-8000-000000000002";
    const CODER_OLD: &str = "deadbeef-0000-4000-8000-000000000003";
    const REVIEWER_MAIN: &str = "7f000000-0000-4000-8000-000000000004";
    const REVIEWER_REFACTOR: &str = "cafe0000-0000-4000-8000-000000000005";

    fn catalog() -> Result<Vec<(Bot, Vec<Session>)>> {
        let coder = bot("coder", CODER)?;
        let reviewer = bot("Reviewer", REVIEWER)?;
        let mut old = session(&coder, CODER_OLD, SessionKind::Thread, "Old spike")?;
        old.archived = true;
        let coder_sessions = vec![
            session(&coder, CODER_MAIN, SessionKind::Main, "Main")?,
            session(&coder, CODER_REFACTOR, SessionKind::Thread, "Refactor")?,
            old,
        ];
        let reviewer_sessions = vec![
            session(&reviewer, REVIEWER_MAIN, SessionKind::Main, "Main")?,
            session(
                &reviewer,
                REVIEWER_REFACTOR,
                SessionKind::Thread,
                "Refactor",
            )?,
        ];
        Ok(vec![(coder, coder_sessions), (reviewer, reviewer_sessions)])
    }

    fn resolved_id(reference: &str) -> Result<String> {
        let found = resolve_session_ref(reference, &catalog()?)?;
        Ok(found.session.id.to_string())
    }

    #[test]
    fn resolves_full_session_uuid_and_bot_uuid() -> Result<()> {
        assert_eq!(resolved_id(CODER_REFACTOR)?, CODER_REFACTOR);
        assert_eq!(resolved_id(&CODER_REFACTOR.to_uppercase())?, CODER_REFACTOR);
        assert_eq!(resolved_id(REVIEWER)?, REVIEWER_MAIN);
        let unknown = "00000000-0000-4000-8000-0000000000ff";
        assert_eq!(
            resolve_session_ref(unknown, &catalog()?),
            Err(ResolveError::NotFound(unknown.to_owned()))
        );
        Ok(())
    }

    #[test]
    fn resolves_unique_id_prefix_case_insensitive_and_without_hyphens() -> Result<()> {
        assert_eq!(resolved_id("1a2b3c")?, CODER_MAIN);
        assert_eq!(resolved_id("1A2B3C4D")?, CODER_MAIN);
        assert_eq!(resolved_id("cafe")?, REVIEWER_REFACTOR);
        assert_eq!(resolved_id("1a2b3c4d-0000-4")?, CODER_MAIN);
        assert_eq!(resolved_id("1a2b3c4d00004")?, CODER_MAIN);
        Ok(())
    }

    #[test]
    fn ambiguous_prefix_lists_candidates() -> Result<()> {
        let err = resolve_session_ref("1a2b", &catalog()?)
            .err()
            .ok_or_else(|| anyhow::anyhow!("expected an ambiguity error"))?;
        match &err {
            ResolveError::Ambiguous { candidates, .. } => {
                let ids: Vec<&str> = candidates.iter().map(|c| c.short_id.as_str()).collect();
                assert_eq!(ids, ["1a2b3c4d", "1a2b9999"]);
            }
            other => anyhow::bail!("expected ambiguity, got {other:?}"),
        }
        let text = err.to_string();
        assert!(text.contains("ambiguous (2 matches)"), "{text}");
        assert!(text.contains("1a2b3c4d  coder  Main"), "{text}");
        assert!(text.contains("1a2b9999  coder  Refactor"), "{text}");
        Ok(())
    }

    #[test]
    fn short_prefix_and_non_hex_are_not_found() -> Result<()> {
        assert_eq!(
            resolve_session_ref("1a2", &catalog()?),
            Err(ResolveError::NotFound("1a2".to_owned()))
        );
        assert!(matches!(
            resolve_session_ref("zzzz", &catalog()?),
            Err(ResolveError::NotFound(_))
        ));
        assert_eq!(
            resolve_session_ref("   ", &catalog()?),
            Err(ResolveError::Empty)
        );
        Ok(())
    }

    #[test]
    fn resolves_exact_title_case_insensitive() -> Result<()> {
        assert_eq!(resolved_id("old spike")?, CODER_OLD);
        let err = resolve_session_ref("refactor", &catalog()?);
        assert!(
            matches!(&err, Err(ResolveError::Ambiguous { candidates, .. }) if candidates.len() == 2),
            "{err:?}"
        );
        Ok(())
    }

    #[test]
    fn resolves_bot_slash_title_and_bot_slash_prefix() -> Result<()> {
        assert_eq!(resolved_id("coder/Refactor")?, CODER_REFACTOR);
        assert_eq!(resolved_id("reviewer/refactor")?, REVIEWER_REFACTOR);
        assert_eq!(resolved_id("coder/dead")?, CODER_OLD);
        assert_eq!(resolved_id("coder/")?, CODER_MAIN);
        assert!(matches!(
            resolve_session_ref("coder/nope", &catalog()?),
            Err(ResolveError::NotFound(_))
        ));
        Ok(())
    }

    #[test]
    fn bot_name_resolves_to_main_session() -> Result<()> {
        assert_eq!(resolved_id("coder")?, CODER_MAIN);
        assert_eq!(resolved_id("REVIEWER")?, REVIEWER_MAIN);
        let found = resolve_session_ref("reviewer", &catalog()?)?;
        assert_eq!(found.bot.name, "Reviewer");
        Ok(())
    }

    #[test]
    fn bot_without_main_session_errors() -> Result<()> {
        let lonely = bot("lonely", "b0000000-0000-4000-8000-000000000009")?;
        let thread = session(
            &lonely,
            "abcd0000-0000-4000-8000-000000000009",
            SessionKind::Thread,
            "Only thread",
        )?;
        let catalog = vec![(lonely, vec![thread])];
        assert_eq!(
            resolve_session_ref("lonely", &catalog),
            Err(ResolveError::NoMainSession("lonely".to_owned()))
        );
        Ok(())
    }

    #[test]
    fn archived_sessions_stay_resolvable() -> Result<()> {
        assert_eq!(resolved_id(CODER_OLD)?, CODER_OLD);
        assert_eq!(resolved_id("deadbeef")?, CODER_OLD);
        assert_eq!(resolved_id("Old Spike")?, CODER_OLD);
        Ok(())
    }

    #[test]
    fn not_found_error_is_descriptive() -> Result<()> {
        let err = resolve_session_ref("nothing-here", &catalog()?)
            .err()
            .ok_or_else(|| anyhow::anyhow!("expected not found"))?;
        let text = err.to_string();
        assert!(text.contains("no session matches `nothing-here`"), "{text}");
        assert!(text.contains("hespa session list"), "{text}");
        Ok(())
    }

    #[test]
    fn ambiguity_list_is_truncated() {
        let candidates: Vec<Candidate> = (0..12)
            .map(|i| Candidate {
                short_id: format!("{i:08x}"),
                bot: "b".to_owned(),
                title: "t".to_owned(),
                archived: i == 0,
            })
            .collect();
        let text = ResolveError::Ambiguous {
            reference: "x".to_owned(),
            candidates,
        }
        .to_string();
        assert!(text.contains("00000000  b  t  [archived]"), "{text}");
        assert!(text.contains("and 2 more"), "{text}");
        assert!(!text.contains("0000000b"), "{text}");
    }
}
