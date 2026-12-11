//! OpenAI-compatible endpoint bots (see `hespa_proto::endpoint`).
//!
//! - [`fetch_models`] lists an endpoint's models from `GET {base_url}/models` and reads the
//!   capability hints common endpoints provide (Venice `model_spec`, OpenRouter
//!   `supported_parameters` / `architecture`, LM Studio / llama.cpp context sizes).
//! - [`EndpointRuntime`] caches those lists briefly per endpoint and key.
//! - [`write_opencode_profile`] writes the per-bot OpenCode config under
//!   `<data_dir>/engines/opencode/<bot id>/`: a custom `@ai-sdk/openai-compatible`
//!   provider whose key is read from `{env:HESPA_ENDPOINT_API_KEY}`, so the key never lands
//!   in a file. OpenCode is pointed at it with `OPENCODE_CONFIG` and keeps its sessions in
//!   a per-bot database (`OPENCODE_DB`); the user's own OpenCode config and credentials are
//!   never written.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use hespa_engine::acp::presets::OPENCODE_ENDPOINT_KEY_VAR;
use hespa_engine::secure_file::{create_private_dir_all, write_private_file_atomic};
use hespa_proto::{EndpointModelInfo, endpoint_host, sort_endpoint_models};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// How long a fetched model list is served from the cache.
pub const MODELS_CACHE_TTL: Duration = Duration::from_secs(300);
/// Upper bound for one `GET /models` request.
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a launch waits for a model list it does not have cached yet.
pub const LAUNCH_FETCH_TIMEOUT: Duration = Duration::from_secs(8);
/// Largest `/models` body read (some endpoints list hundreds of models with metadata).
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Provider id of the endpoint in the generated OpenCode config (models are
/// `hespa/<model id>` there).
pub const OPENCODE_PROVIDER_ID: &str = "hespa";

/// Model-list cache and HTTP client for endpoint bots.
#[derive(Debug)]
pub struct EndpointRuntime {
    client: reqwest::Client,
    cache: Mutex<HashMap<String, (Instant, Vec<EndpointModelInfo>)>>,
}

impl Default for EndpointRuntime {
    fn default() -> Self {
        let client = reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(3))
            .user_agent(concat!("hespa/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            cache: Mutex::new(HashMap::new()),
        }
    }
}

/// Cache key: the base URL plus a digest of the key (the key itself is not kept).
fn cache_key(base_url: &str, api_key: Option<&str>) -> String {
    let digest = Sha256::digest(api_key.unwrap_or_default().as_bytes());
    let short: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{base_url}\n{short}")
}

impl EndpointRuntime {
    /// Cached models for `base_url` and `api_key` when fresh.
    pub fn cached(&self, base_url: &str, api_key: Option<&str>) -> Option<Vec<EndpointModelInfo>> {
        let key = cache_key(base_url, api_key);
        let guard = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .get(&key)
            .filter(|(at, _)| at.elapsed() < MODELS_CACHE_TTL)
            .map(|(_, models)| models.clone())
    }

    /// Models of `base_url`, from the cache unless `refresh`; returns `(models, cached)`.
    pub async fn models(
        &self,
        base_url: &str,
        api_key: Option<&str>,
        refresh: bool,
    ) -> Result<(Vec<EndpointModelInfo>, bool), String> {
        if !refresh && let Some(models) = self.cached(base_url, api_key) {
            return Ok((models, true));
        }
        let models = fetch_models(&self.client, base_url, api_key).await?;
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                cache_key(base_url, api_key),
                (Instant::now(), models.clone()),
            );
        Ok((models, false))
    }
}

/// `GET {base_url}/models` with an optional Bearer key; returns all models, sorted by id.
/// Error messages never contain the key.
pub async fn fetch_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<EndpointModelInfo>, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = client.get(&url).header("Accept", "application/json");
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| {
        let what = if e.is_timeout() {
            "timed out".to_owned()
        } else if e.is_connect() {
            "connection failed".to_owned()
        } else {
            e.without_url().to_string()
        };
        format!("could not reach {url}: {what}")
    })?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(format!(
            "{} rejected the request (HTTP {}): check the API key",
            endpoint_host(base_url),
            status.as_u16()
        ));
    }
    if !status.is_success() {
        return Err(format!("GET {url} returned HTTP {}", status.as_u16()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed reading the model list: {}", e.without_url()))?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err("the model list is too large".to_owned());
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| {
        format!("GET {url} did not return JSON (is this an OpenAI-compatible base URL?)")
    })?;
    parse_models(&body)
}

fn as_u64(v: Option<&Value>) -> Option<u64> {
    v.and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)))
        .filter(|n| *n > 0)
}

fn as_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn str_list_contains(v: Option<&Value>, needle: &str) -> Option<bool> {
    v.and_then(Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s.eq_ignore_ascii_case(needle))
    })
}

/// Parses an OpenAI-style model list (`{"data": [...]}` or a bare array).
pub fn parse_models(body: &Value) -> Result<Vec<EndpointModelInfo>, String> {
    let items = body
        .get("data")
        .or_else(|| body.get("models"))
        .unwrap_or(body)
        .as_array()
        .ok_or_else(|| "the endpoint returned no model list (`data` array)".to_owned())?;
    let mut models: Vec<EndpointModelInfo> = items.iter().filter_map(parse_model).collect();
    sort_endpoint_models(&mut models);
    Ok(models)
}

fn parse_model(item: &Value) -> Option<EndpointModelInfo> {
    let id = as_str(item.get("id")).or_else(|| as_str(item.get("model")))?;
    let spec = item.get("model_spec");
    let caps = spec.and_then(|s| s.get("capabilities"));
    let cap_flag = |name: &str| caps.and_then(|c| c.get(name)).and_then(Value::as_bool);
    let supported = item.get("supported_parameters");
    let cap_list = item.get("capabilities").filter(|c| c.is_array());
    let cap_obj = item.get("capabilities").filter(|c| c.is_object());

    let name = as_str(item.get("name"))
        .or_else(|| as_str(spec.and_then(|s| s.get("name"))))
        .or_else(|| as_str(item.get("display_name")))
        .filter(|n| *n != id);
    let context_length = as_u64(item.get("context_length"))
        .or_else(|| as_u64(spec.and_then(|s| s.get("availableContextTokens"))))
        .or_else(|| as_u64(item.get("context_window")))
        .or_else(|| as_u64(item.get("max_context_length")))
        .or_else(|| {
            as_u64(
                item.get("top_provider")
                    .and_then(|t| t.get("context_length")),
            )
        })
        .or_else(|| as_u64(item.get("meta").and_then(|m| m.get("n_ctx_train"))));
    let max_output_tokens = as_u64(spec.and_then(|s| s.get("maxCompletionTokens")))
        .or_else(|| {
            as_u64(
                item.get("top_provider")
                    .and_then(|t| t.get("max_completion_tokens")),
            )
        })
        .or_else(|| as_u64(item.get("max_output_tokens")))
        .or_else(|| as_u64(item.get("max_completion_tokens")));
    let supports_tools = cap_flag("supportsFunctionCalling")
        .or_else(|| str_list_contains(supported, "tools"))
        .or_else(|| str_list_contains(cap_list, "tools"))
        .or_else(|| {
            cap_obj
                .and_then(|c| c.get("function_calling").or_else(|| c.get("tools")))
                .and_then(Value::as_bool)
        });
    let supports_vision = cap_flag("supportsVision")
        .or_else(|| {
            str_list_contains(
                item.get("architecture")
                    .and_then(|a| a.get("input_modalities")),
                "image",
            )
        })
        .or_else(|| str_list_contains(cap_list, "vision"))
        .or_else(|| {
            cap_obj
                .and_then(|c| c.get("vision"))
                .and_then(Value::as_bool)
        });
    let supports_reasoning = cap_flag("supportsReasoning")
        .or_else(|| str_list_contains(supported, "reasoning").filter(|r| *r))
        .or_else(|| str_list_contains(cap_list, "thinking").filter(|r| *r));
    let offline = spec
        .and_then(|s| s.get("offline"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(EndpointModelInfo {
        id,
        name,
        context_length,
        max_output_tokens,
        supports_tools,
        supports_vision,
        supports_reasoning,
        offline,
        owned_by: as_str(item.get("owned_by")),
    })
}

/// `<data_dir>/engines/opencode/<bot id>`: the endpoint bot's OpenCode config and
/// session database.
pub fn opencode_profile_dir(data_dir: &Path, bot_id: Uuid) -> PathBuf {
    data_dir
        .join("engines")
        .join("opencode")
        .join(bot_id.to_string())
}

/// The OpenCode config of an endpoint bot. `models` are all known models of the endpoint
/// (so a runtime model switch finds them); `selected` is always included.
pub fn render_opencode_config(
    base_url: &str,
    has_key: bool,
    models: &[EndpointModelInfo],
    selected: Option<&str>,
) -> Value {
    let mut entries = Map::new();
    for m in models {
        let mut entry = Map::new();
        entry.insert("name".to_owned(), json!(m.label()));
        if let Some(tools) = m.supports_tools {
            entry.insert("tool_call".to_owned(), json!(tools));
        }
        if m.supports_reasoning == Some(true) {
            entry.insert("reasoning".to_owned(), json!(true));
        }
        if m.supports_vision == Some(true) {
            entry.insert("attachment".to_owned(), json!(true));
        }
        if let Some(context) = m.context_length {
            let mut limit = Map::new();
            limit.insert("context".to_owned(), json!(context));
            if let Some(output) = m.max_output_tokens {
                limit.insert("output".to_owned(), json!(output));
            }
            entry.insert("limit".to_owned(), Value::Object(limit));
        }
        entries.insert(m.id.clone(), Value::Object(entry));
    }
    let selected = selected.map(str::trim).filter(|s| !s.is_empty());
    if let Some(id) = selected
        && !entries.contains_key(id)
    {
        entries.insert(id.to_owned(), json!({ "name": id }));
    }
    let mut options = Map::new();
    options.insert("baseURL".to_owned(), json!(base_url));
    if has_key {
        options.insert(
            "apiKey".to_owned(),
            json!(format!("{{env:{OPENCODE_ENDPOINT_KEY_VAR}}}")),
        );
    }
    let mut config = json!({
        "$schema": "https://opencode.ai/config.json",
        "provider": {
            OPENCODE_PROVIDER_ID: {
                "npm": "@ai-sdk/openai-compatible",
                "name": endpoint_host(base_url),
                "options": Value::Object(options),
                "models": Value::Object(entries),
            }
        },
        "enabled_providers": [OPENCODE_PROVIDER_ID],
    });
    if let Some(id) = selected
        && let Some(obj) = config.as_object_mut()
    {
        let model = json!(format!("{OPENCODE_PROVIDER_ID}/{id}"));
        obj.insert("model".to_owned(), model.clone());
        obj.insert("small_model".to_owned(), model);
    }
    config
}

/// Adds Hespa's loopback MCP server to a generated OpenCode config with Code Mode off, so
/// OpenCode offers its tools to the model directly (and reports them by name) instead of
/// behind its `execute` script tool. The token comes from the process environment.
pub fn add_hespa_mcp_server(config: &mut Value, mcp_url: &str) {
    let server = json!({
        "type": "remote",
        "url": mcp_url,
        "headers": {
            "Authorization": format!("Bearer {{env:{}}}", hespa_engine::acp::MCP_TOKEN_ENV),
        },
        "oauth": false,
        "codemode": false,
    });
    if let Some(obj) = config.as_object_mut() {
        obj.insert("mcp".to_owned(), json!({ HESPA_MCP_SERVER: server }));
    }
}

/// Name of Hespa's MCP server in agent configurations.
pub const HESPA_MCP_SERVER: &str = "hespa";

/// Writes `config` to `<dir>/opencode.json` (directory `0700`, file `0600`) and returns
/// the variables that point OpenCode at it and at the bot's own session database.
pub fn write_opencode_profile(dir: &Path, config: &Value) -> io::Result<Vec<(String, String)>> {
    create_private_dir_all(dir)?;
    let path = dir.join("opencode.json");
    let body = serde_json::to_vec_pretty(config).map_err(io::Error::other)?;
    write_private_file_atomic(&path, &body)?;
    Ok(vec![
        (
            "OPENCODE_CONFIG".to_owned(),
            path.to_string_lossy().into_owned(),
        ),
        (
            "OPENCODE_DB".to_owned(),
            dir.join("opencode.db").to_string_lossy().into_owned(),
        ),
    ])
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_venice_style_model_specs() {
        let body = json!({"object": "list", "data": [
            {"id": "zeta-coder", "type": "text", "owned_by": "venice.ai", "model_spec": {
                "name": "Zeta Coder", "availableContextTokens": 262144, "maxCompletionTokens": 32768,
                "offline": false,
                "capabilities": {"supportsFunctionCalling": true, "supportsVision": false, "supportsReasoning": true}
            }},
            {"id": "alpha-chat", "model_spec": {"capabilities": {"supportsFunctionCalling": false}}},
            {"object": "model"}
        ]});
        let models = parse_models(&body).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "alpha-chat");
        assert!(models[0].lacks_tools());
        let zeta = &models[1];
        assert_eq!(zeta.name.as_deref(), Some("Zeta Coder"));
        assert_eq!(zeta.context_length, Some(262_144));
        assert_eq!(zeta.max_output_tokens, Some(32_768));
        assert_eq!(zeta.supports_tools, Some(true));
        assert_eq!(zeta.supports_vision, Some(false));
        assert_eq!(zeta.supports_reasoning, Some(true));
        assert_eq!(zeta.owned_by.as_deref(), Some("venice.ai"));
    }

    #[test]
    fn parses_openrouter_ollama_and_bare_lists() {
        let body = json!({"data": [
            {"id": "org/m1", "name": "M1", "context_length": 131072,
             "supported_parameters": ["temperature", "tools"],
             "architecture": {"input_modalities": ["text", "image"]},
             "top_provider": {"max_completion_tokens": 8192}},
            {"id": "org/m2", "supported_parameters": ["temperature"]},
        ]});
        let models = parse_models(&body).unwrap();
        assert_eq!(models[0].supports_tools, Some(true));
        assert_eq!(models[0].supports_vision, Some(true));
        assert_eq!(models[0].max_output_tokens, Some(8192));
        assert_eq!(models[1].supports_tools, Some(false));

        // Ollama / LM Studio `/v1/models`: ids only.
        let ollama = json!({"object": "list", "data": [{"id": "llama3.2:latest", "object": "model", "owned_by": "library"}]});
        let models = parse_models(&ollama).unwrap();
        assert_eq!(models[0].id, "llama3.2:latest");
        assert_eq!(models[0].supports_tools, None);
        assert_eq!(models[0].capability_hint(), "");

        let bare = json!([{"id": "b"}, {"id": "a", "max_context_length": 4096}]);
        let models = parse_models(&bare).unwrap();
        assert_eq!(models[0].context_length, Some(4096));
        assert!(parse_models(&json!({"error": "nope"})).is_err());
    }

    #[test]
    fn renders_opencode_config_with_env_key_reference() {
        let mut m = EndpointModelInfo::new("zeta");
        m.context_length = Some(100_000);
        m.max_output_tokens = Some(8_000);
        m.supports_tools = Some(true);
        let cfg = render_opencode_config("https://api.example.com/v1", true, &[m], Some("other"));
        let provider = &cfg["provider"][OPENCODE_PROVIDER_ID];
        assert_eq!(provider["npm"], "@ai-sdk/openai-compatible");
        assert_eq!(provider["options"]["baseURL"], "https://api.example.com/v1");
        assert_eq!(
            provider["options"]["apiKey"],
            format!("{{env:{OPENCODE_ENDPOINT_KEY_VAR}}}")
        );
        assert_eq!(provider["models"]["zeta"]["limit"]["context"], 100_000);
        assert_eq!(provider["models"]["zeta"]["tool_call"], true);
        assert_eq!(provider["models"]["other"]["name"], "other");
        assert_eq!(cfg["model"], "hespa/other");
        assert_eq!(cfg["small_model"], "hespa/other");
        assert_eq!(cfg["enabled_providers"][0], OPENCODE_PROVIDER_ID);

        let keyless = render_opencode_config("http://localhost:11434/v1", false, &[], None);
        assert!(
            keyless["provider"][OPENCODE_PROVIDER_ID]["options"]
                .get("apiKey")
                .is_none()
        );
        assert!(keyless.get("model").is_none());
    }

    #[test]
    fn hespa_mcp_server_has_code_mode_off_and_an_env_token() {
        let mut config = render_opencode_config("http://localhost:11434/v1", false, &[], None);
        add_hespa_mcp_server(&mut config, "http://127.0.0.1:7420/mcp");
        let server = &config["mcp"]["hespa"];
        assert_eq!(server["type"], "remote");
        assert_eq!(server["url"], "http://127.0.0.1:7420/mcp");
        assert_eq!(server["codemode"], false);
        assert_eq!(
            server["headers"]["Authorization"],
            "Bearer {env:HESPA_MCP_BEARER_TOKEN}"
        );
    }

    #[test]
    fn writes_private_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = opencode_profile_dir(tmp.path(), Uuid::nil());
        let env = write_opencode_profile(&dir, &json!({"a": 1})).unwrap();
        assert_eq!(env[0].0, "OPENCODE_CONFIG");
        assert!(Path::new(&env[0].1).exists());
        assert_eq!(env[1].0, "OPENCODE_DB");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
            let mode = std::fs::metadata(&env[0].1).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn cache_key_does_not_contain_the_key() {
        let key = cache_key("https://x/v1", Some("sk-secret-value"));
        assert!(!key.contains("sk-secret"));
        assert_ne!(key, cache_key("https://x/v1", Some("other")));
    }

    async fn serve_once(
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<Option<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.ok()?;
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.ok()?;
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.ok()?;
            Some(req)
        });
        (format!("http://{addr}/v1"), handle)
    }

    #[tokio::test]
    async fn fetches_from_a_fake_models_server_with_bearer_key() {
        let (base, server) = serve_once(
            200,
            r#"{"data":[{"id":"m-b"},{"id":"m-a","context_length":8192}]}"#,
        )
        .await;
        let runtime = EndpointRuntime::default();
        let (models, cached) = runtime.models(&base, Some("sk-test"), false).await.unwrap();
        assert!(!cached);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "m-a");
        let req = server.await.unwrap().unwrap();
        assert!(req.starts_with("GET /v1/models "));
        assert!(
            req.to_ascii_lowercase()
                .contains("authorization: bearer sk-test")
        );
        // Served from the cache now (the one-shot server is gone).
        let (again, cached) = runtime.models(&base, Some("sk-test"), false).await.unwrap();
        assert!(cached);
        assert_eq!(again, models);
        // Another key is a different cache entry.
        assert!(runtime.cached(&base, Some("other")).is_none());
    }

    #[tokio::test]
    async fn reports_rejected_keys_without_echoing_them() {
        let (base, _server) = serve_once(401, r#"{"error":"bad key"}"#).await;
        let runtime = EndpointRuntime::default();
        let err = runtime
            .models(&base, Some("sk-leak-check"), true)
            .await
            .unwrap_err();
        assert!(err.contains("HTTP 401"), "{err}");
        assert!(!err.contains("sk-leak-check"));
    }
}
