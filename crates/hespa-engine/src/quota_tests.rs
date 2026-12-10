use super::*;
use std::path::PathBuf;

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn window_labels_are_human() {
    assert_eq!(window_label_for_minutes(300), "5-hour");
    assert_eq!(window_label_for_minutes(10_080), "weekly");
    assert_eq!(window_label_for_minutes(1_440), "daily");
    assert_eq!(window_label_for_minutes(43_200), "30-day");
    assert_eq!(window_label_for_minutes(120), "2-hour");
    assert_eq!(window_label_for_minutes(45), "45-minute");
    assert_eq!(claude_window_label("five_hour"), "5-hour");
    assert_eq!(claude_window_label("seven_day"), "weekly");
    assert_eq!(claude_window_label("seven_day_opus"), "Opus weekly");
    assert_eq!(
        claude_window_label("seven_day_oauth_apps"),
        "Oauth Apps weekly"
    );
    assert_eq!(claude_window_label("overage"), "overage");
}

#[test]
fn claude_unified_windows_become_one_window_each() {
    let info: Value = serde_json::from_str(
        r#"{"status":"rejected","resetsAt":1797062400,"rateLimitType":"seven_day_opus",
            "unifiedWindows":{
              "five_hour":{"utilization":0.42,"resetsAt":1797000000,"status":"allowed"},
              "seven_day":{"utilization":0.28,"resetsAt":1797062400,"status":"allowed"},
              "seven_day_opus":{"utilization":1.0,"resetsAt":1797062400,"status":"allowed"}}}"#,
    )
    .unwrap();
    let windows = claude_windows(&info);
    assert_eq!(windows.len(), 3);
    let five = windows.iter().find(|w| w.key == "five_hour").unwrap();
    assert_eq!(five.label, "5-hour");
    assert!((five.used_pct.unwrap() - 42.0).abs() < 1e-9);
    assert_eq!(five.resets_at, Some(1_797_000_000));
    assert!(!five.limited);
    let opus = windows.iter().find(|w| w.key == "seven_day_opus").unwrap();
    assert_eq!(opus.label, "Opus weekly");
    assert!(
        opus.limited,
        "the rejected rateLimitType marks its window limited"
    );
}

#[test]
fn claude_legacy_single_window_is_kept() {
    let info: Value = serde_json::from_str(
        r#"{"status":"allowed_warning","resetsAt":1797062400,"rateLimitType":"five_hour","utilization":0.9}"#,
    )
    .unwrap();
    let windows = claude_windows(&info);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].label, "5-hour");
    assert!((windows[0].used_pct.unwrap() - 90.0).abs() < 1e-9);
}

#[test]
fn claude_recorded_fixture_reports_its_weekly_window() {
    let raw = fixture("claude_2_1_336_turn.jsonl");
    let line = raw
        .lines()
        .find(|l| l.contains("rate_limit_event"))
        .expect("fixture has a rate_limit_event");
    let val: Value = serde_json::from_str(line).unwrap();
    let windows = claude_windows(&val["rate_limit_info"]);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].key, "seven_day");
    assert_eq!(windows[0].label, "weekly");
    assert!(windows[0].used_pct.is_some());
}

#[test]
fn codex_read_fixture_parses_plan_and_windows() {
    let val: Value = serde_json::from_str(&fixture("codex_0_160_0_rate_limits_read.json")).unwrap();
    let quota = parse_codex_rate_limits_read(&val);
    assert_eq!(quota.engine, EngineKind::Codex);
    assert_eq!(quota.account.as_deref(), Some("free"));
    assert!(quota.reported && quota.can_refresh);
    assert_eq!(quota.windows.len(), 1);
    let w = &quota.windows[0];
    assert_eq!(w.key, "codex:primary");
    assert_eq!(w.label, "30-day");
    assert_eq!(w.used_pct, Some(1.0));
    assert_eq!(w.resets_at, Some(1_799_426_922));
    assert_eq!(w.source, QuotaSource::Read);
    assert!(!w.limited);
}

#[test]
fn codex_multi_bucket_read_labels_extra_limits_and_marks_reached() {
    let val = json!({
        "ordinaryUsageAllowed": false,
        "rateLimits": {"limitId": "codex", "primary": {"usedPercent": 30, "windowDurationMins": 300}},
        "rateLimitsByLimitId": {
            "codex": {
                "limitId": "codex",
                "planType": "pro",
                "primary": {"usedPercent": 30, "windowDurationMins": 300, "resetsAt": 10},
                "secondary": {"usedPercent": 70, "windowDurationMins": 10080, "resetsAt": 20}
            },
            "spark": {
                "limitId": "spark",
                "limitName": "Spark",
                "rateLimitReachedType": "rate_limit_reached",
                "primary": {"usedPercent": 95, "windowDurationMins": 10080}
            }
        }
    });
    let quota = parse_codex_rate_limits_read(&val);
    assert_eq!(quota.account.as_deref(), Some("pro"));
    let labels: Vec<_> = quota.windows.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["5-hour", "weekly", "Spark weekly"]);
    let spark = quota
        .windows
        .iter()
        .find(|w| w.key == "spark:primary")
        .unwrap();
    assert!(
        spark.limited,
        "rateLimitReachedType marks the fullest window"
    );
}

#[test]
fn codex_sparse_notification_snapshot_maps_both_windows() {
    let snap = json!({
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": 5},
        "secondary": null,
        "planType": "plus"
    });
    let (windows, plan, reached) = codex_snapshot_windows(&snap, QuotaSource::Stream);
    assert_eq!(windows.len(), 1);
    assert!(windows[0].limited);
    assert_eq!(plan.as_deref(), Some("plus"));
    assert!(!reached);
}

#[test]
fn agy_usage_fixture_parses_groups_and_buckets() {
    let quota = parse_agy_usage(&fixture("agy_1_5_28_usage.json")).unwrap();
    assert_eq!(quota.engine, EngineKind::Antigravity);
    assert_eq!(quota.windows.len(), 4);
    let weekly = quota
        .windows
        .iter()
        .find(|w| w.key == "gemini-weekly")
        .unwrap();
    assert_eq!(weekly.label, "Gemini Models weekly");
    assert!((weekly.used_pct.unwrap() - 57.229_334).abs() < 0.001);
    assert_eq!(
        weekly.resets_at,
        Some(
            chrono::DateTime::parse_from_rfc3339("2026-12-12T22:04:37Z")
                .unwrap()
                .timestamp()
        )
    );
    let third_party_5h = quota.windows.iter().find(|w| w.key == "3p-5h").unwrap();
    assert_eq!(third_party_5h.label, "Claude and GPT models 5-hour");
    assert_eq!(third_party_5h.used_pct, Some(0.0));
    assert_eq!(third_party_5h.resets_at, None);
}

#[test]
fn agy_usage_failures_are_errors() {
    assert!(parse_agy_usage("not json").is_err());
    assert!(
        parse_agy_usage(r#"{"status":"ERROR","error":"not signed in"}"#)
            .unwrap_err()
            .contains("not signed in")
    );
    assert!(parse_agy_usage(r#"{"status":"SUCCESS"}"#).is_err());
}

#[cfg(unix)]
fn write_script(dir: &std::path::Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

#[cfg(unix)]
#[tokio::test]
async fn reads_quota_from_fake_codex_app_server() {
    let tmp = tempfile::tempdir().unwrap();
    let reply = fixture("codex_0_160_0_rate_limits_read.json");
    let script = format!(
        r#"#!/bin/sh
[ "$1" = "app-server" ] || exit 2
while IFS= read -r line; do
  case "$line" in
    *'"id":1'*) echo '{{"method":"configWarning","params":{{}}}}'; echo '{{"id":1,"result":{{"userAgent":"fake","codexHome":"/tmp"}}}}' ;;
    *'account/rateLimits/read'*) echo '{{"id":2,"result":{reply}}}' ;;
  esac
done
"#,
        reply = reply.trim()
    );
    let bin = write_script(tmp.path(), "codex", &script);
    let quota = read_codex_quota(&bin).await.unwrap();
    assert_eq!(quota.windows.len(), 1);
    assert_eq!(quota.account.as_deref(), Some("free"));
}

#[cfg(unix)]
#[tokio::test]
async fn codex_read_errors_surface_the_rpc_message() {
    let tmp = tempfile::tempdir().unwrap();
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"id":1'*) echo '{"id":1,"result":{"userAgent":"fake"}}' ;;
    *'account/rateLimits/read'*) echo '{"id":2,"error":{"code":-32600,"message":"not logged in"}}' ;;
  esac
done
"#;
    let bin = write_script(tmp.path(), "codex", script);
    let err = read_codex_quota(&bin).await.unwrap_err();
    assert!(err.to_string().contains("not logged in"), "{err}");
}

#[cfg(unix)]
#[tokio::test]
async fn reads_quota_from_fake_agy() {
    let tmp = tempfile::tempdir().unwrap();
    let fixture_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agy_1_5_28_usage.json");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = usage ] && [ \"$2\" = --json ] || exit 2\ncat '{}'\n",
        fixture_path.display()
    );
    let bin = write_script(tmp.path(), "agy", &script);
    let quota = read_agy_quota(&bin).await.unwrap();
    assert_eq!(quota.windows.len(), 4);

    let failing = write_script(
        tmp.path(),
        "agy-fail",
        "#!/bin/sh\necho 'please run agy login' >&2\nexit 1\n",
    );
    let err = read_agy_quota(&failing).await.unwrap_err();
    assert!(err.to_string().contains("agy login"), "{err}");
}
