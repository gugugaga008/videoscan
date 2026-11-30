//! M8 regression coverage. These tests are authored here; execution belongs to parent.
use super::*;
use crate::models::ProviderConfig;

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("videoscan-diagnostic-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
    fn join(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        for _ in 0..5 {
            if fs::remove_dir_all(&self.0).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
fn fixture() -> (TestDir, Arc<AppStore>, Arc<Diagnostics>) {
    let tmp = TestDir::new();
    let store = Arc::new(AppStore::open(&tmp.join("data")).unwrap());
    let diagnostics = Diagnostics::new(store.clone(), None);
    (tmp, store, diagnostics)
}
fn provider(store: &AppStore, key: &str, header_value: &str) -> ProviderConfig {
    store
        .upsert_provider(&ProviderConfig {
            id: "diagnostic-provider".into(),
            name: "诊断测试供应商".into(),
            api_key: key.into(),
            enabled: false,
            base_url: "https://url-user:url-password@example.invalid/v1?nonce=url-query-secret"
                .into(),
            headers: BTreeMap::from([("X-Ordinary-Routing-Label".into(), header_value.into())]),
            ..Default::default()
        })
        .unwrap()
}
fn all_log_text(root: &Path) -> String {
    allowed_logs(root)
        .unwrap()
        .iter()
        .map(|(p, _, _)| fs::read_to_string(p).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}
fn assert_absent(text: &str, secrets: &[&str]) {
    for secret in secrets {
        let mut escaped = (*secret).to_owned();
        for _ in 0..8 {
            assert!(
                !text.contains(&escaped),
                "secret or JSON-escaped secret was not masked: {secret:?}"
            );
            let quoted = serde_json::to_string(&escaped).unwrap();
            let next = quoted[1..quoted.len() - 1].to_owned();
            if next == escaped {
                break;
            }
            escaped = next;
        }
        assert!(
            !text.contains(&percent_encode(secret)),
            "URL-encoded secret was not masked: {secret:?}"
        );
    }
}
fn insert_legacy_error(
    conn: &Connection,
    id: &str,
    at: &str,
    category: &str,
    raw: &str,
    context: &str,
) -> Result<()> {
    conn.execute("INSERT INTO error_logs(id,occurred_at,category,summary,raw_error,context_json) VALUES(?1,?2,?3,'旧版错误记录',?4,?5)",
        params![id, at, category, raw, context])?;
    Ok(())
}

#[test]
fn discarded_draft_and_legacy_queue_messages_never_leak_after_rotation_and_restart() {
    let (tmp, store, diagnostics) = fixture();
    let draft = ["K_draft_a7b9".to_owned(), "H_draft_c2d8".to_owned()];
    diagnostics.remember_secrets(&draft).unwrap();
    diagnostics
        .record(ErrorContext::new(
            "provider",
            "HTTP 400 rejected K_draft_a7b9 / H_draft_c2d8; retained root cause",
        ))
        .unwrap();
    let source = tmp.join("legacy.mp4");
    fs::write(&source, b"legacy queue fixture").unwrap();
    let video = store
        .import_videos(&[source.to_string_lossy().into_owned()], "default", false)
        .unwrap()
        .imported
        .remove(0);
    let mut task = store.enqueue_tasks(&[video.id], "full").unwrap().remove(0);
    task.status = "failed".into();
    task.error_message = Some("echo K_old_opaque / H_old_opaque".into());
    task.last_status_note = Some("retry K_old_opaque / H_old_opaque".into());
    store.update_queue_task(&task).unwrap();
    provider(&store, "K_new_opaque", "H_new_opaque");
    drop(diagnostics);
    let restarted = Diagnostics::new(store.clone(), None);
    let destination = tmp.join("restart-diagnostics.zip");
    restarted.export_diagnostic_report(&destination, 7).unwrap();
    let mut archive = zip::ZipArchive::new(File::open(&destination).unwrap()).unwrap();
    let mut combined = String::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        combined.push_str(&text);
    }
    assert_absent(
        &combined,
        &[
            "K_draft_a7b9",
            "H_draft_c2d8",
            "K_old_opaque",
            "H_old_opaque",
            "K_new_opaque",
            "H_new_opaque",
        ],
    );
    assert!(combined.contains("retained root cause"));
    assert!(combined.contains("rawQueueMessagesExcluded"));
    assert!(
        store
            .get_queue_task(&task.id)
            .unwrap()
            .unwrap()
            .error_message
            .unwrap()
            .contains("K_old_opaque"),
        "legacy row remains private and unmodified; export is fail-closed"
    );
}

#[test]
fn scheduled_failure_metadata_uses_persisted_task_routing_not_global_defaults() {
    let (tmp, store, diagnostics) = fixture();
    let provider = provider(&store, "night-key-secret", "night-header-secret");
    let source = tmp.join("a.mp4");
    fs::write(&source, b"diagnostic metadata fixture").unwrap();
    let video = store
        .import_videos(&[source.to_string_lossy().into_owned()], "default", false)
        .unwrap()
        .imported
        .remove(0);
    let mut task = store
        .enqueue_tasks(&[video.id.clone()], "full")
        .unwrap()
        .remove(0);
    let mut routing = store.load_settings().model_routing;
    routing.overview.provider_id = provider.id.clone();
    routing.overview.model = "night-only-model".into();
    task.routing_override_json = Some(serde_json::to_string(&routing).unwrap());
    store.update_queue_task(&task).unwrap();
    let item = diagnostics
        .record(ErrorContext {
            stage: "overview".into(),
            task_id: Some(task.id),
            video_id: Some(video.id),
            ..ErrorContext::new(
                "queue",
                "HTTP 401 caused by night-key-secret / night-header-secret",
            )
        })
        .unwrap();
    assert_eq!(item.provider_name.as_deref(), Some(provider.name.as_str()));
    assert_eq!(item.model_name.as_deref(), Some("night-only-model"));
    assert_absent(
        &item.raw_error,
        &["night-key-secret", "night-header-secret"],
    );
}

#[test]
fn sanitizer_masks_bearer_sk_json_headers_and_nested_escaped_json() {
    let secrets = [
        "sk-short",
        "sk-very_long_key_0123456789",
        "json-api-secret",
        "authorization-secret",
        "x-api-secret",
        "ordinary-header-secret",
    ];
    let raw = format!("request failed: Bearer {}; sk-very_long_key_0123456789; Authorization: Basic authorization-secret\n{{\"apiKey\":\"json-api-secret\",\"x-api-key\":\"x-api-secret\",\"headers\":{{\"X-Ordinary-Label\":\"ordinary-header-secret\"}}}}; cause: preserved root error", secrets[0]);
    let clean = sanitize_secrets(&raw);
    assert_absent(&clean, &secrets);
    assert!(clean.contains("preserved root error"));
    assert!(clean.contains(REDACTED));
    let mut nested = json!({ "apiKey": "json-api-secret", "headers": { "Not-A-Secret-Name": "ordinary-header-secret" },
        "inner": { "api_key": "x-api-secret", "Authorization": "authorization-secret" } }).to_string();
    for _ in 0..8 {
        let wrapped = json!({ "stderr": nested, "cause": "preserved root error" }).to_string();
        let clean = sanitize_secrets(&wrapped);
        serde_json::from_str::<Value>(&clean).unwrap();
        assert_absent(&clean, &secrets);
        nested = serde_json::to_string(&nested).unwrap();
        // Also exercise SDK output that strips the outer JSON-string quotation marks.
        let fragment = format!(
            "remote body: {}; end of chain",
            &nested[1..nested.len() - 1]
        );
        let clean = sanitize_secrets(&fragment);
        assert_absent(&clean, &secrets);
    }
    let unicode_key = r#"transport: {"\u0061piKey":"unicode-key-secret"}"#;
    assert!(!sanitize_secrets(unicode_key).contains("unicode-key-secret"));
    let custom_auth = sanitize_secrets("Authorization: CustomScheme custom-auth-secret parameter=second-auth-secret\nroot cause retained");
    assert_absent(&custom_auth, &["custom-auth-secret", "second-auth-secret"]);
    assert!(custom_auth.contains("root cause retained"));
}

#[test]
fn configured_opaque_values_are_masked_before_json_and_token_rewrites() {
    let values = [
        "prefix***REDACTED***suffix",
        r#"{"echo":"opaque-json-header-secret"}"#,
        "Bearer abc\\def,header-secret-tail",
        "Basic opaque-basic-value",
        "  opaque-trimmed-secret  ",
    ];
    let mut redactor = SecretRedactor::default();
    for value in values {
        redactor.add(value);
    }
    for value in values {
        let text = redactor.text(&format!("unmarked echo: {value}; root cause retained"), 0);
        assert_absent(&text, &[value]);
        assert!(text.contains("root cause retained"));
        let structured = redactor.json(json!({ "unmarked": value })).unwrap();
        serde_json::from_str::<Value>(&structured).unwrap();
        assert_absent(&structured, &[value]);
    }
    assert_absent(
        &redactor.text("echo opaque-trimmed-secret and opaque-basic-value", 0),
        &["opaque-trimmed-secret", "opaque-basic-value"],
    );
    assert!(!redactor
        .text(values[1], 0)
        .contains("opaque-json-header-secret"));
}

#[test]
fn export_fragment_edges_mask_a_newly_configured_key_split_across_legacy_pieces() {
    let secret = "brand-new-秘密-header-secret";
    let mut redactor = SecretRedactor::default();
    redactor.add(secret);
    let split = secret.find("header").unwrap();
    let first = redactor.fragment(&format!("old log prefix {}", &secret[..split]));
    let second = redactor.fragment(&format!("{} old log suffix", &secret[split..]));
    assert!(!format!("{first}{second}").contains(secret));
    assert!(!first.ends_with(&secret[..split]));
    assert!(!second.starts_with(&secret[split..]));
    assert!(first.contains(REDACTED));
    assert!(second.contains(REDACTED));
}

#[test]
fn sanitizer_scrubs_url_userpass_all_query_values_and_fragments() {
    let raw = "proxy failure at https://private-user:p%40ss-word@example.invalid/v1?token=url-token-value&anything=nonstandard-query-secret#fragment-secret";
    let clean = sanitize_secrets(raw);
    assert_absent(
        &clean,
        &[
            "private-user",
            "p%40ss-word",
            "p@ss-word",
            "url-token-value",
            "nonstandard-query-secret",
            "fragment-secret",
        ],
    );
    assert!(clean.contains("example.invalid"));
    assert!(
        !sanitize_secrets("https://example.invalid/?bare-query-secret")
            .contains("bare-query-secret")
    );
    let structured = json!({ "endpoint": raw, "password": "plain-password", "requestHeaders": { "Random-Name": "unmarked-secret" },
        "headers_json": "{\"Random\":\"encoded-header-secret\"}" }).to_string();
    let clean = sanitize_secrets(&structured);
    serde_json::from_str::<Value>(&clean).unwrap();
    assert_absent(
        &clean,
        &["plain-password", "unmarked-secret", "encoded-header-secret"],
    );
    // Invalid percent escapes and non-ASCII characters must not panic while inspecting URLs.
    let _ = sanitize_secrets("https://example.invalid/?token=%中文 and 代理失败");
}

#[test]
fn classifier_covers_required_categories_statuses_chinese_advice_and_targets() {
    for (raw, expected, target) in [
        (
            "request failed: HTTP 401 Unauthorized",
            "vlm_auth",
            "settings:providers",
        ),
        ("HTTP 403 Forbidden", "vlm_auth", "settings:providers"),
        (
            "HTTP 429 Too Many Requests; request apiKey was configured",
            "vlm_rate_limit",
            "settings:concurrency",
        ),
        ("HTTP 404 model_not_found", "vlm_http", "settings:routing"),
        (
            "request timed out after 180s",
            "vlm_timeout",
            "settings:providers",
        ),
        (
            "HTTP 504 Gateway Timeout",
            "vlm_timeout",
            "settings:providers",
        ),
        (
            "JSON: choices[0] contains 空文本",
            "vlm_bad_response",
            "settings:routing",
        ),
        (
            "Connect error: dns TLS proxy 10061",
            "network",
            "settings:providers",
        ),
        ("ffmpeg 未找到, exit code 1", "ffmpeg", "settings:deps"),
        ("ffprobe subprocess failed", "ffmpeg", "settings:deps"),
        ("hevc codec yuv420p10le videoWidth=0", "codec", ""),
        (
            "SQLite: permission denied, no space left on device",
            "storage",
            "settings:storage",
        ),
        ("unrecognized root cause", "unknown", ""),
    ] {
        let result = classify_error(raw);
        assert_eq!(result.category, expected, "{raw}");
        assert_eq!(result.action_target, target, "{raw}");
        assert!(result.summary.chars().any(|c| !c.is_ascii()));
        assert!(result.suggested_fix.chars().any(|c| !c.is_ascii()));
    }
    assert_eq!(
        classify_with_context("JSON.parse failed", "frontend", "ui", None).category,
        "frontend"
    );
    assert_eq!(
        classify_with_context("dispatch failed", "queue", "overview", None).category,
        "queue"
    );
    assert_eq!(
        classify_with_context("generic HTTP failure", "queue", "overview", Some(429)).category,
        "vlm_rate_limit"
    );
    assert_eq!(
        classify_error("ffmpeg process failed after 0.504 seconds").category,
        "ffmpeg"
    );
    assert_eq!(
        classify_error("ffmpeg process failed after 0.504 seconds").http_status,
        None
    );
    assert_eq!(
        classify_error("opaque_401_value; HTTP 429 Too Many Requests").category,
        "vlm_rate_limit"
    );
}

#[test]
fn recording_preserves_full_causes_and_masks_live_disabled_provider_headers_everywhere() {
    let (_tmp, store, diagnostics) = fixture();
    let first_key = "opaque-provider-secret-ONE";
    let first_header = "arbitrary-header-value-ONE";
    let mut config = provider(&store, first_key, first_header);
    let mut settings = store.load_settings();
    settings.overview_model.api_key = "legacy-overview-secret".into();
    settings.detail_model.api_key = "legacy-detail-secret".into();
    store.save_settings(&settings).unwrap();
    let error = anyhow!("OS metadata failure: permission denied; {first_key}; {first_header}")
        .context("读取原视频元数据失败")
        .context("预览代理准备失败");
    let mut context = ErrorContext::from_error("media_server", &error);
    context.stage = "player".into();
    context.context =
        json!({ "echo": first_header, "extra": settings, "endpoint": config.base_url });
    let item = diagnostics.record(context).unwrap();
    assert!(item.raw_error.contains("预览代理准备失败"));
    assert!(item.raw_error.contains("读取原视频元数据失败"));
    assert!(item
        .raw_error
        .contains("OS metadata failure: permission denied"));
    let text = serde_json::to_string(&item).unwrap();
    assert_absent(
        &text,
        &[
            first_key,
            first_header,
            "legacy-overview-secret",
            "legacy-detail-secret",
            "url-user",
            "url-password",
            "url-query-secret",
        ],
    );
    let sqlite_raw = store
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT raw_error || context_json FROM error_logs WHERE id=?1",
                [&item.id],
                |r| r.get::<_, String>(0),
            )?)
        })
        .unwrap();
    assert_absent(&sqlite_raw, &[first_key, first_header]);
    // Providers are read on EVERY operation, not just when Diagnostics is constructed.
    config.api_key = "opaque-provider-secret-TWO".into();
    config.headers.insert(
        "NothingSensitiveInThisName".into(),
        "new-live-header-secret".into(),
    );
    store.upsert_provider(&config).unwrap();
    let escaped_header = "quote-\"slash-\\unicode-秘密-header-value";
    config
        .headers
        .insert("OrdinaryHeader".into(), escaped_header.into());
    store.upsert_provider(&config).unwrap();
    let nested = serde_json::to_string(&json!({ "unmarkedEcho": escaped_header })).unwrap();
    diagnostics
        .record_message(
            "http",
            "warn",
            &format!("{first_key}; opaque-provider-secret-TWO; new-live-header-secret; {nested}"),
            Some(json!({ "unknown": escaped_header })),
        )
        .unwrap();
    let logs = all_log_text(&store.data_dir());
    assert_absent(
        &logs,
        &[
            first_key,
            first_header,
            "opaque-provider-secret-TWO",
            "new-live-header-secret",
            escaped_header,
        ],
    );
    for line in logs.lines().filter(|line| !line.is_empty()) {
        assert!(serde_json::from_str::<Value>(line).unwrap().is_object());
    }
    assert_eq!(
        diagnostics.get_error(&item.id).unwrap().unwrap().id,
        item.id
    );
}

#[test]
fn aggregation_uses_entire_window_not_recent_limit_and_clear_returns_count() {
    let (_tmp, store, diagnostics) = fixture();
    let first = diagnostics
        .record(ErrorContext::new("vision", "HTTP 429 Too Many Requests"))
        .unwrap();
    let mut warn = ErrorContext::new("vision", "HTTP 429 RateLimit");
    warn.level = "warn".into();
    diagnostics.record(warn).unwrap();
    let old = diagnostics
        .record(ErrorContext::new("vision", "HTTP 401 Unauthorized"))
        .unwrap();
    store
        .with_connection(|conn| {
            conn.execute(
                "UPDATE error_logs SET occurred_at=?2 WHERE id=?1",
                params![
                    old.id,
                    (Utc::now() - chrono::Duration::days(10)).to_rfc3339()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    let report = diagnostics.get_error_analysis(None, Some(1)).unwrap();
    assert_eq!(report.window_days, 7);
    assert_eq!(report.total_errors, 2);
    assert_eq!(report.recent_errors.len(), 1);
    assert_eq!(report.categories.len(), 1);
    assert_eq!(report.categories[0].category, "vlm_rate_limit");
    assert_eq!(report.categories[0].count, 2);
    assert_eq!(report.health_level, "warning");
    assert_eq!(
        diagnostics
            .get_error_analysis(Some(30), None)
            .unwrap()
            .total_errors,
        3
    );
    assert!(diagnostics.get_error("unknown-id").unwrap().is_none());
    assert_eq!(
        diagnostics.get_error(&first.id).unwrap().unwrap().id,
        first.id
    );
    assert_eq!(diagnostics.clear_error_logs().unwrap(), 3);
    assert!(diagnostics.get_error(&first.id).unwrap().is_none());
    assert_eq!(diagnostics.clear_error_logs().unwrap(), 0);
    let healthy = diagnostics.get_error_analysis(Some(0), Some(0)).unwrap();
    assert_eq!(healthy.window_days, 1);
    assert_eq!(healthy.health_level, "healthy");
    let mut fatal = ErrorContext::new("queue", "dispatch failed");
    fatal.severity = "fatal".into();
    diagnostics.record(fatal).unwrap();
    assert_eq!(
        diagnostics
            .get_error_analysis(None, None)
            .unwrap()
            .health_level,
        "critical"
    );
}

#[test]
fn rotation_uses_20_mib_cap_and_monotonically_increasing_daily_shards() {
    let (_tmp, store, diagnostics) = fixture();
    let today = Local::now().date_naive();
    let logs = store.data_dir().join("logs");
    let base = logs.join(format!("videoscan-{}.jsonl", today.format("%Y-%m-%d")));
    File::create(&base).unwrap().set_len(MAX_LOG_BYTES).unwrap();
    diagnostics
        .record_message("rotation", "info", "first rotated message", None)
        .unwrap();
    let first = logs.join(format!("videoscan-{}.1.jsonl", today.format("%Y-%m-%d")));
    let first_line: Value =
        serde_json::from_str(fs::read_to_string(&first).unwrap().trim()).unwrap();
    assert_eq!(first_line["module"], "rotation");
    assert_eq!(first_line["message"], "first rotated message");
    assert_eq!(fs::metadata(&base).unwrap().len(), MAX_LOG_BYTES);
    File::options()
        .write(true)
        .open(&first)
        .unwrap()
        .set_len(MAX_LOG_BYTES)
        .unwrap();
    diagnostics
        .record_message("rotation", "warn", "second rotated message", None)
        .unwrap();
    let second = logs.join(format!("videoscan-{}.2.jsonl", today.format("%Y-%m-%d")));
    assert!(second.is_file());
    assert!(fs::metadata(second).unwrap().len() <= MAX_LOG_BYTES);
    assert_eq!(
        parse_log_filename("videoscan-2026-01-01.12.jsonl")
            .unwrap()
            .1,
        12
    );
    for name in [
        "videoscan-2026-01-01.0.jsonl",
        "videoscan-2026-01-01.01.jsonl",
        "videoscan-2026-99-99.jsonl",
        "videoscan-2026-01-01.jsonl.zip",
        "videoscan-2026-01-01.1.2.jsonl",
        "../videoscan-2026-01-01.jsonl",
    ] {
        assert!(parse_log_filename(name).is_none(), "{name}");
    }
}

#[test]
fn startup_and_next_day_cleanup_keep_14_dates_and_only_remove_allowlisted_plain_logs() {
    let tmp = TestDir::new();
    let store = Arc::new(AppStore::open(&tmp.join("data")).unwrap());
    let root = store.data_dir();
    let logs = root.join("logs");
    fs::create_dir(&logs).unwrap();
    let today = Local::now().date_naive();
    let old = today.checked_sub_days(Days::new(14)).unwrap();
    let oldest_kept = today.checked_sub_days(Days::new(13)).unwrap();
    let old_name = format!("videoscan-{}.jsonl", old.format("%Y-%m-%d"));
    let old_shard = format!("videoscan-{}.2.jsonl", old.format("%Y-%m-%d"));
    let kept_name = format!("videoscan-{}.jsonl", oldest_kept.format("%Y-%m-%d"));
    for name in [&old_name, &old_shard, &kept_name] {
        fs::write(logs.join(name), b"{}\n").unwrap();
    }
    let unrelated = format!("{old_name}.backup");
    fs::write(logs.join(&unrelated), b"untouched private file").unwrap();
    fs::write(logs.join("notes.jsonl"), b"untouched unrelated file").unwrap();
    fs::write(
        logs.join("videoscan-2026-99-99.jsonl"),
        b"untouched invalid date",
    )
    .unwrap();
    let directory = logs.join(format!("videoscan-{}.9.jsonl", old.format("%Y-%m-%d")));
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("important"), b"not a log file").unwrap();
    let diagnostics = Diagnostics::new(store.clone(), None);
    assert!(!logs.join(&old_name).exists());
    assert!(!logs.join(&old_shard).exists());
    assert!(logs.join(&kept_name).exists());
    assert!(logs.join(&unrelated).exists());
    assert!(logs.join("notes.jsonl").exists());
    assert!(directory.join("important").exists());
    let mut state = diagnostics.lock().unwrap();
    assert_eq!(maintain_logs(&root, today, &mut state).unwrap(), 0);
    assert_eq!(
        maintain_logs(&root, today.succ_opt().unwrap(), &mut state).unwrap(),
        1
    );
    assert!(!logs.join(&kept_name).exists());
}

#[test]
fn error_table_ddl_is_idempotent_and_each_write_caps_rows_at_2000() {
    let (tmp, store, diagnostics) = fixture();
    let now = Utc::now();
    store
        .with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            for index in 0..=MAX_ERROR_ROWS {
                insert_legacy_error(
                    &tx,
                    &format!("seed-{index:04}"),
                    &(now - chrono::Duration::seconds((MAX_ERROR_ROWS - index + 100) as i64))
                        .to_rfc3339(),
                    "unknown",
                    "legacy cause",
                    "{}",
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .unwrap();
    let latest = diagnostics
        .record(ErrorContext::new("vision", "HTTP 401 Unauthorized"))
        .unwrap();
    store
        .with_connection(|conn| {
            let count: usize =
                conn.query_row("SELECT COUNT(*) FROM error_logs", [], |r| r.get(0))?;
            assert_eq!(count, MAX_ERROR_ROWS);
            let oldest: usize = conn.query_row(
                "SELECT COUNT(*) FROM error_logs WHERE id IN ('seed-0000','seed-0001')",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(oldest, 0);
            Ok(())
        })
        .unwrap();
    let report = diagnostics.get_error_analysis(Some(1), Some(5)).unwrap();
    assert_eq!(report.total_errors, MAX_ERROR_ROWS);
    assert_eq!(report.recent_errors.len(), 5);
    assert_eq!(report.recent_errors[0].id, latest.id);
    // Open again against the existing schema, rows and indexes (no destructive migration).
    let reopened = AppStore::open(&tmp.join("data")).unwrap();
    reopened.with_connection(|conn| {
        let count: usize = conn.query_row("SELECT COUNT(*) FROM error_logs", [], |r| r.get(0))?;
        let indexes: usize = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name IN ('idx_error_logs_time','idx_error_logs_category')", [], |r| r.get(0))?;
        assert_eq!(count, MAX_ERROR_ROWS);
        assert_eq!(indexes, 2);
        Ok(())
    }).unwrap();
}

#[test]
fn export_is_valid_zip_double_sanitizes_legacy_rows_logs_and_contains_no_database_or_backups() {
    let (tmp, store, diagnostics) = fixture();
    let key = "opaque-key-that-is-not-sk-prefixed";
    let header = "opaque-bespoke-header-value";
    provider(&store, key, header);
    let mut settings = store.load_settings();
    settings.overview_model.api_key = "legacy-endpoint-API-secret".into();
    store.save_settings(&settings).unwrap();
    diagnostics
        .record(ErrorContext::new(
            "vision",
            format!("HTTP 401 denied: {key}; {header}"),
        ))
        .unwrap();
    let secret_context = json!({ "unrecognizedEcho": header, "settings": settings }).to_string();
    store
        .with_connection(|conn| {
            insert_legacy_error(
                conn,
                "legacy-unredacted",
                &Utc::now().to_rfc3339(),
                "network",
                &format!("old provider failure: {key}; {header}"),
                &secret_context,
            )
        })
        .unwrap();
    let today = Local::now().date_naive();
    let root = store.data_dir();
    let logs = root.join("logs");
    let legacy_log = logs.join(format!("videoscan-{}.3.jsonl", today.format("%Y-%m-%d")));
    fs::write(&legacy_log, format!("{}\n", json!({ "ts": Utc::now().to_rfc3339(), "level": "error", "module": "legacy",
        "message": format!("{key} / {header}"), "meta": { "unmarked": header,
            "escaped": serde_json::to_string(&json!({ "apiKey": key, "headers": { "Other-Name": header } })).unwrap() } }))).unwrap();
    fs::write(
        root.join("private-backup.zip"),
        b"DO_NOT_EXPORT_BACKUP_BYTES",
    )
    .unwrap();
    fs::write(
        root.join("private-config.json"),
        b"DO_NOT_EXPORT_CONFIG_FILE",
    )
    .unwrap();
    fs::write(logs.join("notes.jsonl"), b"DO_NOT_EXPORT_UNRELATED_LOG").unwrap();
    fs::create_dir(logs.join("nested")).unwrap();
    fs::write(
        logs.join("nested")
            .join(format!("videoscan-{}.jsonl", today.format("%Y-%m-%d"))),
        b"DO_NOT_EXPORT_NESTED_FILE",
    )
    .unwrap();
    let destination = tmp.join("reports/diagnostics.zip");
    let exported = diagnostics
        .export_diagnostic_report(&destination, 7)
        .unwrap();
    assert_eq!(PathBuf::from(exported), destination);
    let mut archive = zip::ZipArchive::new(File::open(&destination).unwrap()).unwrap();
    let mut entries = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().to_owned();
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        assert!(
            matches!(
                name.as_str(),
                "diagnosis-report.md" | "errors.json" | "system-snapshot.json"
            ) || name
                .strip_prefix("logs/")
                .and_then(parse_log_filename)
                .is_some(),
            "unexpected archive path: {name}"
        );
        entries.insert(name, text);
    }
    for name in ["diagnosis-report.md", "errors.json", "system-snapshot.json"] {
        assert!(entries.contains_key(name), "{name}");
    }
    assert!(entries.keys().any(|n| n.starts_with("logs/")));
    let all_text = entries.values().cloned().collect::<Vec<_>>().join("\n");
    assert_absent(
        &all_text,
        &[
            key,
            header,
            "legacy-endpoint-API-secret",
            "url-user",
            "url-password",
            "url-query-secret",
            "DO_NOT_EXPORT_BACKUP_BYTES",
            "DO_NOT_EXPORT_CONFIG_FILE",
            "DO_NOT_EXPORT_UNRELATED_LOG",
            "DO_NOT_EXPORT_NESTED_FILE",
            "SQLite format 3",
        ],
    );
    let errors: Value = serde_json::from_str(&entries["errors.json"]).unwrap();
    assert_eq!(errors.as_array().unwrap().len(), 2);
    let snapshot: Value = serde_json::from_str(&entries["system-snapshot.json"]).unwrap();
    assert_eq!(snapshot["databaseRows"]["error_logs"], 2);
    assert!(snapshot["queue"]["tasks"].is_array());
    assert!(snapshot["tools"]["ffmpeg"]["found"].is_boolean());
    assert!(snapshot["tools"]["ffprobe"]["found"].is_boolean());
    assert_eq!(snapshot["security"]["databaseIncluded"], false);
    assert_eq!(snapshot["security"]["backupsIncluded"], false);
    let provider = snapshot["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "diagnostic-provider")
        .unwrap();
    assert_eq!(provider["apiKey"], REDACTED);
    assert_eq!(provider["headers"]["X-Ordinary-Routing-Label"], REDACTED);
    assert!(entries["diagnosis-report.md"].contains("FFmpeg / FFprobe"));
    assert!(entries["diagnosis-report.md"].contains("最近 30 条报错详情"));
    assert!(entries["diagnosis-report.md"].contains("最近队列任务状态"));
    for (name, text) in &entries {
        if name.starts_with("logs/") {
            for line in text.lines() {
                assert!(serde_json::from_str::<Value>(line).unwrap().is_object());
            }
        }
    }
}

#[test]
fn diagnostic_io_follows_live_store_across_migrated_and_fresh_directory_switches() {
    let (tmp, store, diagnostics) = fixture();
    let original = store.data_dir();
    provider(&store, "migrating-api-secret", "migrating-header-secret");
    let before = diagnostics
        .record(ErrorContext::new("queue", "before migration"))
        .unwrap();
    let old_logs = all_log_text(&original);
    store.change_data_dir(&tmp.join("migrated"), true).unwrap();
    let migrated = store.data_dir();
    diagnostics
        .record_message(
            "migration",
            "info",
            "after migrated switch; migrating-api-secret; migrating-header-secret",
            None,
        )
        .unwrap();
    assert_eq!(all_log_text(&original), old_logs);
    assert!(all_log_text(&migrated).contains("after migrated switch"));
    assert!(diagnostics.get_error(&before.id).unwrap().is_some());
    store.change_data_dir(&tmp.join("fresh"), false).unwrap();
    let fresh = store.data_dir();
    assert!(diagnostics.get_error(&before.id).unwrap().is_none());
    let after = diagnostics
        .record(ErrorContext::new(
            "queue",
            "after fresh switch migrating-api-secret migrating-header-secret",
        ))
        .unwrap();
    assert!(diagnostics.get_error(&after.id).unwrap().is_some());
    assert!(all_log_text(&fresh).contains("after fresh switch"));
    assert_absent(
        &all_log_text(&fresh),
        &["migrating-api-secret", "migrating-header-secret"],
    );
    assert_eq!(all_log_text(&original), old_logs);
}

#[test]
fn diagnostics_write_failures_return_without_recursive_logging_and_corrupt_logs_fail_closed() {
    let (tmp, store, diagnostics) = fixture();
    let logs = store.data_dir().join("logs");
    fs::remove_dir(&logs).unwrap();
    fs::write(&logs, b"not a directory").unwrap();
    let error = diagnostics
        .record(ErrorContext::new("storage", "original metadata failure"))
        .unwrap_err();
    assert!(format!("{error:#}").contains("日志目录"));
    assert_eq!(
        diagnostics
            .get_error_analysis(None, None)
            .unwrap()
            .total_errors,
        0
    );
    fs::remove_file(&logs).unwrap();
    fs::create_dir(&logs).unwrap();
    let name = format!("videoscan-{}.jsonl", Local::now().format("%Y-%m-%d"));
    fs::write(logs.join(name), b"SQLite format 3\0NOT_A_JSON_LOG").unwrap();
    let destination = tmp.join("invalid-report.zip");
    assert!(diagnostics
        .export_diagnostic_report(&destination, 7)
        .is_err());
    assert!(!destination.exists());
    assert!(!fs::read_dir(&tmp.0).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".videoscan-diagnostic-")));
    assert!(diagnostics
        .export_diagnostic_report(&tmp.join("bad-extension.db"), 7)
        .is_err());
}

#[cfg(unix)]
#[test]
fn retention_and_export_ignore_symbolic_log_files_and_log_directory_links_are_rejected() {
    use std::os::unix::fs::symlink;
    let (tmp, store, diagnostics) = fixture();
    let private = tmp.join("private.txt");
    fs::write(&private, b"PRIVATE_LINK_CONTENT").unwrap();
    let logs = store.data_dir().join("logs");
    let today = Local::now().date_naive();
    let link = logs.join(format!("videoscan-{}.99.jsonl", today.format("%Y-%m-%d")));
    symlink(&private, &link).unwrap();
    let old = today.checked_sub_days(Days::new(20)).unwrap();
    let old_link = logs.join(format!("videoscan-{}.jsonl", old.format("%Y-%m-%d")));
    symlink(&private, &old_link).unwrap();
    assert!(allowed_logs(&store.data_dir()).unwrap().is_empty());
    let mut state = DiagnosticState::default();
    assert_eq!(
        maintain_logs(&store.data_dir(), today, &mut state).unwrap(),
        0
    );
    assert!(fs::symlink_metadata(old_link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_to_string(&private).unwrap(),
        "PRIVATE_LINK_CONTENT"
    );
    fs::remove_file(link).unwrap();
    // A legitimate log is still exportable, but no symlink target is copied.
    diagnostics
        .record_message("test", "info", "safe message", None)
        .unwrap();
    let destination = tmp.join("safe.zip");
    diagnostics
        .export_diagnostic_report(&destination, 7)
        .unwrap();
    let mut archive = zip::ZipArchive::new(File::open(destination).unwrap()).unwrap();
    for index in 0..archive.len() {
        let mut text = String::new();
        archive
            .by_index(index)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert!(!text.contains("PRIVATE_LINK_CONTENT"));
    }
    fs::remove_dir_all(&logs).unwrap();
    let outside = tmp.join("outside-logs");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, &logs).unwrap();
    assert!(diagnostics
        .record_message("test", "info", "must not follow directory", None)
        .is_err());
    assert!(fs::read_dir(outside).unwrap().next().is_none());
}

#[test]
fn os_version_never_contains_replacement_characters() {
    let value = os_version();
    let text = serde_json::to_string(&value).unwrap();
    assert!(
        !text.contains('\u{FFFD}'),
        "OS 版本信息必须 100% 无乱码: {text}"
    );
    assert!(
        value
            .get("text")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| !text.trim().is_empty()),
        "OS 版本必须探测到非空文本"
    );
}

#[test]
fn provider_display_names_survive_while_secrets_stay_masked() {
    // The real-world trap: a short apiKey equal to the provider name used to drag
    // the display name into the global redaction set (name became ***REDACTED***).
    let mut redactor = SecretRedactor::default();
    redactor.collect(
        &serde_json::json!([
            { "id": "p1", "name": "magpie", "apiKey": "magpie", "headers": {} }
        ]),
        false,
    );
    let masked = redactor.text("供应商 magpie 请求失败（连接超时）", 0);
    assert!(masked.contains("magpie"), "供应商显示名必须可读: {masked}");
    // Long credentials still enter the global substring set and get masked.
    let mut strict = SecretRedactor::default();
    strict.add("sk-long-secret-key-123456");
    let leaked = strict.text("上游返回 sk-long-secret-key-123456 无效", 0);
    assert!(leaked.contains("***REDACTED***"), "长密钥必须严格打码: {leaked}");
    assert!(!leaked.contains("123456"));
}
