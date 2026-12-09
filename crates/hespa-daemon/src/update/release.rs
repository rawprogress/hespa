//! Release discovery: GitHub Releases metadata, semver comparison, and downloads.

use std::time::Duration;

use async_trait::async_trait;
use semver::Version;
use serde::{Deserialize, Serialize};

use super::{CURRENT_VERSION, UpdateError};

/// A downloadable file attached to a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

/// Subset of the GitHub release object the updater needs (field names match the API).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub tag_name: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

impl ReleaseInfo {
    /// Parsed version of the tag (`v1.2.3` or `1.2.3`).
    #[must_use]
    pub fn version(&self) -> Option<Version> {
        parse_version(&self.tag_name)
    }

    #[must_use]
    pub fn asset(&self, name: &str) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// Name of the release archive for `target` (`hespa-v1.2.3-<target>.tar.gz`).
    #[must_use]
    pub fn archive_name(&self, target: &str) -> String {
        let tag = if self.tag_name.starts_with('v') {
            self.tag_name.clone()
        } else {
            format!("v{}", self.tag_name)
        };
        format!("hespa-{tag}-{target}.tar.gz")
    }
}

/// Parses a release tag or version string, accepting an optional leading `v`.
#[must_use]
pub fn parse_version(raw: &str) -> Option<Version> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix('v').unwrap_or(trimmed);
    Version::parse(stripped).ok()
}

/// Returns the release version when it is a stable, published release strictly
/// newer than `current`. Drafts, prereleases, and pre-release versions are ignored.
#[must_use]
pub fn newer_stable_version(current: &str, release: &ReleaseInfo) -> Option<Version> {
    if release.draft || release.prerelease {
        return None;
    }
    let candidate = release.version()?;
    if !candidate.pre.is_empty() {
        return None;
    }
    let current = parse_version(current)?;
    (candidate > current).then_some(candidate)
}

/// Result of a "latest release" lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LatestRelease {
    /// `304 Not Modified` for the supplied `ETag`: reuse the cached release.
    NotModified,
    /// The repository has no published release.
    NoRelease,
    /// A fresh release object plus its `ETag` (if any).
    Fresh {
        release: Box<ReleaseInfo>,
        etag: Option<String>,
    },
}

/// Source of release metadata and assets (GitHub in production, fixtures in tests).
#[async_trait]
pub trait ReleaseSource: Send + Sync + std::fmt::Debug {
    /// Looks up the latest published release, honoring a cached `ETag`.
    async fn latest(&self, etag: Option<&str>) -> Result<LatestRelease, UpdateError>;

    /// Downloads an asset, failing once more than `max_bytes` would be read.
    async fn download(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, UpdateError>;
}

/// Derives `owner/name` from a GitHub repository URL (`https://github.com/owner/name[.git]`).
#[must_use]
pub fn repo_slug_from_url(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://github.com/")
        .or_else(|| url.trim().strip_prefix("http://github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    normalize_repo_slug(rest)
}

/// Validates an `owner/name` slug (ASCII alphanumerics, `-`, `_`, `.`).
#[must_use]
pub fn normalize_repo_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('/');
    let (owner, name) = trimmed.split_once('/')?;
    let valid = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (valid(owner) && valid(name)).then(|| format!("{owner}/{name}"))
}

/// Repository to pull releases from: config override, else this crate's repository URL.
#[must_use]
pub fn resolve_repo(config_repo: Option<&str>) -> Option<String> {
    if let Some(raw) = config_repo.map(str::trim).filter(|s| !s.is_empty()) {
        return normalize_repo_slug(raw).or_else(|| repo_slug_from_url(raw));
    }
    repo_slug_from_url(env!("CARGO_PKG_REPOSITORY"))
}

/// GitHub Releases client. Sends no credentials and no identifiers beyond a
/// generic `User-Agent: hespa-updater/<version>`.
#[derive(Debug, Clone)]
pub struct GithubSource {
    client: reqwest::Client,
    api_base: String,
    repo: String,
}

/// Default GitHub REST API base URL.
pub const GITHUB_API_BASE: &str = "https://api.github.com";

/// Release API base: env override, then config, then [`GITHUB_API_BASE`].
#[must_use]
pub fn resolve_api_base(env_value: Option<&str>, config_value: Option<&str>) -> String {
    env_value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| config_value.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(GITHUB_API_BASE)
        .trim_end_matches('/')
        .to_owned()
}

/// Accepts `https://` URLs, and plain `http://` only for loopback hosts
/// (`localhost`, `127.0.0.0/8`, `::1`) so a local mirror or test server works
/// without ever downgrading remote traffic to cleartext.
pub fn check_url_allowed(raw: &str) -> Result<reqwest::Url, UpdateError> {
    let url = reqwest::Url::parse(raw)
        .map_err(|e| UpdateError::Metadata(format!("invalid URL `{raw}`: {e}")))?;
    match url.scheme() {
        "https" => Ok(url),
        "http" => {
            let loopback = url.host_str().is_some_and(|host| {
                host.eq_ignore_ascii_case("localhost")
                    || host
                        .trim_start_matches('[')
                        .trim_end_matches(']')
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            });
            if loopback {
                Ok(url)
            } else {
                Err(UpdateError::Metadata(format!(
                    "refusing plain http for non-loopback URL `{raw}` (use https)"
                )))
            }
        }
        other => Err(UpdateError::Metadata(format!(
            "unsupported URL scheme `{other}` in `{raw}`"
        ))),
    }
}

impl GithubSource {
    #[must_use]
    pub fn new(repo: &str) -> Self {
        Self::with_api_base(repo, GITHUB_API_BASE)
    }

    /// Uses a custom API base (tests point this at a local server).
    #[must_use]
    pub fn with_api_base(repo: &str, api_base: &str) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(format!("hespa-updater/{CURRENT_VERSION}"))
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            api_base: api_base.trim_end_matches('/').to_owned(),
            repo: repo.to_owned(),
        }
    }
}

#[async_trait]
impl ReleaseSource for GithubSource {
    async fn latest(&self, etag: Option<&str>) -> Result<LatestRelease, UpdateError> {
        let url = check_url_allowed(&format!(
            "{}/repos/{}/releases/latest",
            self.api_base, self.repo
        ))?;
        let mut req = self
            .client
            .get(url)
            .timeout(Duration::from_secs(30))
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(tag) = etag.filter(|s| !s.is_empty()) {
            req = req.header(reqwest::header::IF_NONE_MATCH, tag);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(LatestRelease::NotModified);
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(LatestRelease::NoRelease);
        }
        if !status.is_success() {
            let message = if status == reqwest::StatusCode::FORBIDDEN
                || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            {
                "rate limited by GitHub; will retry later".to_owned()
            } else {
                status
                    .canonical_reason()
                    .unwrap_or("unexpected status")
                    .to_owned()
            };
            return Err(UpdateError::Http {
                status: status.as_u16(),
                message,
            });
        }
        let new_etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        let release: ReleaseInfo = serde_json::from_slice(&bytes)
            .map_err(|e| UpdateError::Metadata(format!("invalid release JSON: {e}")))?;
        Ok(LatestRelease::Fresh {
            release: Box::new(release),
            etag: new_etag,
        })
    }

    async fn download(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, UpdateError> {
        let parsed = check_url_allowed(url)?;
        let mut resp = self
            .client
            .get(parsed)
            .timeout(Duration::from_secs(600))
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .send()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(UpdateError::Http {
                status: status.as_u16(),
                message: format!("download of {url} failed"),
            });
        }
        if resp.content_length().is_some_and(|len| len > max_bytes) {
            return Err(UpdateError::TooLarge { limit: max_bytes });
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?
        {
            if (out.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
                return Err(UpdateError::TooLarge { limit: max_bytes });
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}
