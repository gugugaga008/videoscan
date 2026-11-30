use super::*;
use crate::{models::*, pipeline, runtime};
use serde_json::{json, Value};
use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};
use tokio_util::sync::CancellationToken;

struct TestRoot(PathBuf);
impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Fixture {
    store: Arc<AppStore>,
    queue: Arc<QueueManager>,
    scheduler: Arc<SchedulerManager>,
    root: TestRoot,
}
impl Fixture {
    fn new() -> Self {
        let root =
            TestRoot(std::env::temp_dir().join(format!("videoscan_m9_{}", uuid::Uuid::new_v4())));
        fs::create_dir_all(&root.0).unwrap();
        let store = Arc::new(AppStore::open(&root.0.join("data")).unwrap());
        let mut settings = store.load_settings();
        settings.concurrency.max_extract_workers = 1;
        settings.concurrency.max_vlm_workers = 1;
        settings.concurrency.max_retries = 0;
        store.save_settings(&settings).unwrap();
        let queue = QueueManager::new(store.clone()).unwrap();
        let scheduler = SchedulerManager::new(store.clone(), queue.clone(), None);
        Self {
            store,
            queue,
            scheduler,
            root,
        }
    }
    fn video(&self, id: &str, status: &str, duration: f64) -> VideoRecord {
        let source = self.root.0.join(format!("sources/{id}.mp4"));
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, id).unwrap();
        let output = self.root.0.join(format!("data/work/{id}"));
        fs::create_dir_all(&output).unwrap();
        let image = output.join("frame.jpg");
        image::RgbImage::from_pixel(32, 32, image::Rgb([70, 80, 90]))
            .save(&image)
            .unwrap();
        let frame = json!({"index":1,"timestamp":0.0,"timecode":"00:00","path":image,"filename":"frame.jpg","score":1.0,"binScore":1.0,"kind":"hot","quality":{"sharpness":10.0,"luma":90.0,"contrast":10.0,"entropy":1.0},"note":""});
        let extraction: ExtractionResult = serde_json::from_value(json!({"outputDir":output,"budget":1,"mode":"custom","sampleFps":1.0,"binSec":10.0,"bins":[],"frames":[frame],"contactSheets":[image],"coverPath":image,"sheetQuality":90,"hotBins":1,"coldBins":0,"candidates":1,"elapsedMs":1})).unwrap();
        fs::write(
            output.join("selected.json"),
            serde_json::to_vec(&extraction).unwrap(),
        )
        .unwrap();
        let video: VideoRecord = serde_json::from_value(json!({"id":id,"projectId":"default","filePath":source,"filename":format!("{id}.mp4"),"outputDir":output,"status":status,"errorMessage":null,"meta":{"width":32,"height":32,"fps":1.0,"duration":duration,"codec":"h264","sizeMb":1.0},"extraction":extraction,"overview":null,"detailResults":[],"enriched":null,"createdAt":format!("2026-01-{:02}T00:00:00Z",id.bytes().next().unwrap_or(b'a') % 20 + 1),"updatedAt":"2026-01-01T00:00:00Z"})).unwrap();
        self.store.upsert_video(&video).unwrap();
        video
    }
    fn rule(&self, input: ScheduleRuleInput) -> ScheduleRule {
        self.scheduler.upsert_rule(input).unwrap()
    }
}
fn input() -> ScheduleRuleInput {
    ScheduleRuleInput {
        name: "夜间规则".into(),
        ..Default::default()
    }
}
fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
    Local.with_ymd_and_hms(y, m, d, h, min, 0).single().unwrap()
}
fn all_day_rule(f: &Fixture) -> ScheduleRule {
    f.rule(ScheduleRuleInput {
        days_of_week: vec![5],
        ..input()
    })
}

#[test]
fn friday_and_sunday_windows_use_yesterdays_weekday_and_exclusive_end() {
    let f = Fixture::new();
    let mut r = all_day_rule(&f);
    assert!(is_in_window(&r, 5, 22 * 60 + 30));
    assert!(is_in_window(&r, 6, 2 * 60));
    assert!(!is_in_window(&r, 6, 6 * 60));
    assert!(!is_in_window(&r, 6, 22 * 60 + 30));
    let friday = window_at(&r, at(2026, 1, 2, 22, 30)).unwrap();
    let saturday = window_at(&r, at(2026, 1, 3, 2, 0)).unwrap();
    assert_eq!(friday.key, saturday.key);
    assert_eq!(friday.ends_at, at(2026, 1, 3, 6, 0));
    r.days_of_week = vec![7];
    assert!(is_in_window(&r, 7, 23 * 60));
    assert!(is_in_window(&r, 1, 1));
    assert!(!is_in_window(&r, 1, 6 * 60));
    assert_eq!(
        window_at(&r, at(2026, 1, 4, 23, 0)).unwrap().key,
        window_at(&r, at(2026, 1, 5, 1, 0)).unwrap().key
    );
    r.start_time = "01:00".into();
    r.end_time = "03:00".into();
    r.days_of_week = vec![1];
    assert!(is_in_window(&r, 1, 60));
    assert!(!is_in_window(&r, 1, 180));
    assert!(!is_in_window(&r, 7, 120));
}

#[test]
fn validates_all_day_weekday_scope_routing_and_finite_sqlite_budget_ranges() {
    let f = Fixture::new();
    let mut bad = Vec::new();
    let mut r = input();
    r.end_time = r.start_time.clone();
    bad.push(r);
    let mut r = input();
    r.start_time = "24:00".into();
    bad.push(r);
    let mut r = input();
    r.end_time = "06:60".into();
    bad.push(r);
    let mut r = input();
    r.start_time = "1:00".into();
    bad.push(r);
    let mut r = input();
    r.days_of_week.clear();
    bad.push(r);
    let mut r = input();
    r.days_of_week = vec![0, 8];
    bad.push(r);
    let mut r = input();
    r.override_vlm_workers = Some(0);
    bad.push(r);
    let mut r = input();
    r.override_vlm_workers = Some(11);
    bad.push(r);
    let mut r = input();
    r.scope_kind = "unknown".into();
    bad.push(r);
    let mut r = input();
    r.scope_kind = "project".into();
    r.scope_value = "deleted".into();
    bad.push(r);
    let mut r = input();
    r.scope_kind = "folder".into();
    r.scope_value = f.root.0.join("missing").to_string_lossy().into();
    bad.push(r);
    for cost in [-1.0, f64::NAN, f64::INFINITY] {
        let mut r = input();
        r.max_cost_rmb_per_run = cost;
        bad.push(r);
    }
    let mut r = input();
    r.max_tokens_per_run = u64::MAX;
    bad.push(r);
    let mut r = input();
    r.override_model_enabled = true;
    r.override_routing.detail.provider_id = "missing".into();
    bad.push(r);
    let mut r = input();
    r.override_routing.overview.temperature = f32::NAN;
    bad.push(r);
    for r in bad {
        assert!(f.scheduler.upsert_rule(r).is_err());
    }
    let r = f.rule(input());
    let wire = serde_json::to_value(&r).unwrap();
    assert!(wire["overrideRouting"].is_object());
    assert!(wire["daysOfWeek"].is_array());
    assert!(wire.get("start_time").is_none());
    let mut run = ScheduleRun {
        id: "r".into(),
        rule_id: r.id.clone(),
        rule_name: r.name.clone(),
        started_at: String::new(),
        ended_at: None,
        status: "running".into(),
        videos_queued: 100,
        videos_completed: 0,
        videos_failed: 0,
        tokens_used: 0,
        estimated_cost_rmb: 0.0,
        stop_reason: String::new(),
        consecutive_fails: 0,
        window_key: None,
        window_ends_at: None,
        manual_trigger: true,
    };
    assert!(!budget_reached(&r, &run));
    run.videos_completed = 100;
    run.tokens_used = 999999;
    run.estimated_cost_rmb = 999.0;
    assert!(!budget_reached(&r, &run));
    for n in 0..3 {
        let mut r = r.clone();
        match n {
            0 => r.max_videos_per_run = 100,
            1 => r.max_tokens_per_run = 999999,
            _ => r.max_cost_rmb_per_run = 999.0,
        };
        assert!(budget_reached(&r, &run));
    }
    run.videos_completed = 0;
    run.tokens_used = 0;
    run.estimated_cost_rmb = 0.0;
    let mut r = r;
    r.max_videos_per_run = 1;
    assert!(
        !budget_reached(&r, &run),
        "queued count is not completed count"
    );
}

#[test]
fn candidates_filter_conflicts_missing_completed_and_sort_then_truncate() {
    let f = Fixture::new();
    for (id, status, duration) in [
        ("a", "idle", 40.0),
        ("b", "error", 10.0),
        ("c", "paused", 20.0),
        ("d", "cancelled", 30.0),
        ("e", "completed", 1.0),
        ("f", "idle", 2.0),
        ("g", "idle", 3.0),
        ("h", "idle", 4.0),
    ] {
        f.video(id, status, duration);
    }
    let queued = f
        .queue
        .enqueue(&["f".into()], "overview")
        .unwrap()
        .remove(0);
    f.queue.control(&queued.id, "pause").unwrap();
    let missing = f.store.get_video("g").unwrap().unwrap();
    fs::remove_file(missing.file_path).unwrap();
    f.store.delete_video("h", false).unwrap();
    let r = f.rule(ScheduleRuleInput {
        max_videos_per_run: 3,
        ..input()
    });
    let run = f.scheduler.trigger_now(&r.id).unwrap();
    assert_eq!(run.videos_queued, 3);
    let scheduled: Vec<_> = f
        .store
        .list_queue_tasks()
        .unwrap()
        .into_iter()
        .filter(|t| task_run_id(t) == Some(run.id.as_str()))
        .collect();
    assert_eq!(
        scheduled
            .iter()
            .map(|t| t.video_id.as_str())
            .collect::<Vec<_>>(),
        vec!["b", "c", "d"]
    );
    assert!(scheduled
        .iter()
        .all(|t| t.trigger_source.starts_with("schedule:")));
    assert_eq!(
        f.store.get_queue_task(&queued.id).unwrap().unwrap().status,
        "paused"
    );
    f.scheduler.stop_run(&run.id).unwrap();
    // These paused tasks are active conflicts, never silently stolen by a later rule.
    let r = f.rule(ScheduleRuleInput {
        include_failed: false,
        ..input()
    });
    let run = f.scheduler.trigger_now(&r.id).unwrap();
    let ids: Vec<_> = f
        .store
        .list_queue_tasks()
        .unwrap()
        .into_iter()
        .filter(|t| task_run_id(t) == Some(run.id.as_str()))
        .map(|t| t.video_id)
        .collect();
    assert_eq!(ids, vec!["a"]);
}

#[test]
fn candidate_sort_modes_are_deterministic_with_failed_first_and_creation_time_ordering() {
    for (order, expected) in [
        ("newest_first", vec!["c", "b", "a"]),
        ("oldest_first", vec!["a", "b", "c"]),
        ("shortest_first", vec!["c", "b", "a"]),
        ("failed_first", vec!["b", "a", "c"]),
    ] {
        let f = Fixture::new();
        f.video("a", "idle", 30.0);
        f.video("b", "error", 20.0);
        f.video("c", "idle", 10.0);
        let rule = f.rule(ScheduleRuleInput {
            sort_order: order.into(),
            ..input()
        });
        let run = f.scheduler.trigger_now(&rule.id).unwrap();
        let ids: Vec<_> = f
            .store
            .list_queue_tasks()
            .unwrap()
            .into_iter()
            .filter(|t| task_run_id(t) == Some(run.id.as_str()))
            .map(|t| t.video_id)
            .collect();
        assert_eq!(ids, expected, "{order}");
    }
}

#[test]
fn folder_scope_uses_real_path_components_and_project_scope_follows_moves() {
    let f = Fixture::new();
    let mut a = f.video("a", "idle", 1.0);
    let mut b = f.video("b", "error", 2.0);
    for (v, dir) in [(&mut a, "album"), (&mut b, "album-other")] {
        let parent = f.root.0.join(dir);
        fs::create_dir_all(&parent).unwrap();
        let path = parent.join(&v.filename);
        fs::rename(&v.file_path, &path).unwrap();
        v.file_path = path.to_string_lossy().into();
        v.source_folder = "stale/untrusted".into();
        f.store.upsert_video(v).unwrap();
    }
    let r = f.rule(ScheduleRuleInput {
        scope_kind: "folder".into(),
        scope_value: f.root.0.join("album").to_string_lossy().into(),
        ..input()
    });
    let run = f.scheduler.trigger_now(&r.id).unwrap();
    assert_eq!(run.videos_queued, 1);
    assert_eq!(f.store.list_queue_tasks().unwrap()[0].video_id, "a");
    f.scheduler.stop_run(&run.id).unwrap();
    let p = f
        .store
        .upsert_project(&ProjectInput {
            name: "移动项目".into(),
            ..Default::default()
        })
        .unwrap();
    f.store
        .move_videos_to_project(&["b".into()], &p.id)
        .unwrap();
    let r = f.rule(ScheduleRuleInput {
        scope_kind: "project".into(),
        scope_value: p.id.clone(),
        ..input()
    });
    let run = f.scheduler.trigger_now(&r.id).unwrap();
    let t = f
        .store
        .list_queue_tasks()
        .unwrap()
        .into_iter()
        .find(|t| task_run_id(t) == Some(run.id.as_str()))
        .unwrap();
    assert_eq!(t.video_id, "b");
    assert_eq!(t.project_id, p.id);
}

async fn request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&buf[..n]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..end]);
            let len = headers
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length:")
                        .map(|s| s.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            if bytes.len() >= end + 4 + len {
                return serde_json::from_slice(&bytes[end + 4..end + 4 + len]).unwrap();
            }
        }
    }
}
async fn reply(socket: &mut TcpStream, content: Value, model: &str, tokens: u64) {
    let body=json!({"model":model,"choices":[{"message":{"content":content.to_string()}}],"usage":{"prompt_tokens":tokens-1,"completion_tokens":1,"total_tokens":tokens}}).to_string();
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
}
fn configure_override(f: &Fixture, url: &str) -> ModelRoutingConfig {
    f.store
        .upsert_provider(&ProviderConfig {
            id: "night".into(),
            name: "夜间专属".into(),
            base_url: url.into(),
            models: vec![
                "night-overview".into(),
                "night-detail".into(),
                "night-merge".into(),
                "night-ask".into(),
            ],
            price_per_million_rmb: 10.0,
            ..Default::default()
        })
        .unwrap();
    let mut routing = ModelRoutingConfig::default();
    for (route, model) in [
        (&mut routing.overview, "night-overview"),
        (&mut routing.detail, "night-detail"),
        (&mut routing.merge, "night-merge"),
        (&mut routing.ask, "night-ask"),
    ] {
        route.provider_id = "night".into();
        route.model = model.into();
        route.max_tokens = 1234;
    }
    routing
}
#[tokio::test]
async fn token_or_cost_budget_is_applied_on_response_before_next_phase_without_double_charging_resume(
) {
    for cost_budget in [false, true] {
        let f = Fixture::new();
        f.video("a", "idle", 10.0);
        f.video("b", "idle", 20.0);
        f.video("c", "idle", 30.0);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let routing =
            configure_override(&f, &format!("http://{}/v1", listener.local_addr().unwrap()));
        let before = serde_json::to_value(f.store.load_settings()).unwrap();
        let rule = f.rule(ScheduleRuleInput {
            override_model_enabled: true,
            override_routing: routing,
            override_vlm_workers: Some(2),
            max_tokens_per_run: if cost_budget { 0 } else { 150 },
            max_cost_rmb_per_run: if cost_budget { 0.0015 } else { 0.0 },
            ..input()
        });
        let run = f.scheduler.trigger_now(&rule.id).unwrap();
        assert!(run.manual_trigger);
        assert!(run.window_ends_at.is_none());
        let mut claims = f.queue.claim_tasks().unwrap();
        let (task, token) = claims.remove(0);
        assert_eq!(
            f.queue
                .context_for_task(&task, token.clone())
                .vlm_slots
                .available_permits(),
            2
        );
        assert_eq!(
            f.queue
                .context(CancellationToken::new())
                .vlm_slots
                .available_permits(),
            1
        );
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let sent = request(&mut socket).await;
            assert_eq!(sent["model"], "night-overview");
            assert_eq!(sent["max_tokens"], 1234);
            reply(&mut socket,json!({"overall_summary":"paid overview","detail_segments":[{"start_sec":1.0,"end_sec":3.0,"label":"must not start detail","reason":"paid phase checkpoint"}]}),"night-overview",150).await;
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err(),
                "a second paid request must not start after budget"
            );
        });
        tokio::time::timeout(
            Duration::from_secs(10),
            f.queue.clone().execute(task.clone(), token.clone()),
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert!(!token.is_cancelled());
        let video = f.store.get_video(&task.video_id).unwrap().unwrap();
        assert_eq!(video.status, "paused");
        assert_eq!(video.overview.as_ref().unwrap().usage.total_tokens, 150);
        assert!(video.detail_results.is_empty());
        assert!(video.error_message.is_none());
        let saved = f.store.get_queue_task(&task.id).unwrap().unwrap();
        assert_eq!(saved.status, "paused");
        assert_eq!(saved.tokens_used, 150);
        assert!(saved.error_id.is_none());
        assert!(saved.error_category.is_none());
        let r = f.store.get_schedule_run(&run.id).unwrap().unwrap();
        assert_eq!(r.status, "paused_budget");
        assert_eq!(r.tokens_used, 150);
        assert!((r.estimated_cost_rmb - 0.0015).abs() < 1e-9);
        assert_eq!(r.videos_failed, 0);
        assert_eq!(r.consecutive_fails, 0);
        // Claimed-but-not-started workers also see the run-local barrier, never hard cancel.
        for (other, other_token) in claims {
            assert!(!other_token.is_cancelled());
            f.queue.clone().execute(other, other_token).await;
        }
        assert_eq!(
            serde_json::to_value(f.store.load_settings()).unwrap(),
            before
        );
        // Explicit resume detaches from the old run; old paid overview is reused for free.
        let resumed = f.queue.control(&task.id, "resume").unwrap();
        assert_eq!(resumed.trigger_source, "manual");
        let mut settings = f.store.load_settings();
        settings.auto_run_detail_pass = false;
        f.store.save_settings(&settings).unwrap();
        let (manual, manual_token) = f
            .queue
            .claim_tasks()
            .unwrap()
            .into_iter()
            .find(|(t, _)| t.id == task.id)
            .unwrap();
        f.queue.clone().execute(manual, manual_token).await;
        assert_eq!(
            f.store.get_queue_task(&task.id).unwrap().unwrap().status,
            "completed"
        );
        assert_eq!(
            f.store
                .get_schedule_run(&run.id)
                .unwrap()
                .unwrap()
                .tokens_used,
            150,
            "old paid checkpoint must not be counted again"
        );
    }
}

#[tokio::test]
async fn window_end_pauses_only_run_queued_tasks_and_commits_current_paid_overview_without_cancel()
{
    let f = Fixture::new();
    for (id, duration) in [("a", 10.0), ("b", 20.0), ("c", 30.0), ("manual", 40.0)] {
        f.video(id, "idle", duration);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let routing = configure_override(&f, &format!("http://{}/v1", listener.local_addr().unwrap()));
    let rule = f.rule(ScheduleRuleInput {
        override_model_enabled: true,
        override_routing: routing,
        ..input()
    });
    let manual = f
        .queue
        .enqueue(&["manual".into()], "full")
        .unwrap()
        .remove(0);
    let ends = Local::now() + ChronoDuration::hours(2);
    let run = f
        .queue
        .enqueue_schedule(&rule, Some("window-test"), Some(&ends.to_rfc3339()), false)
        .unwrap()
        .unwrap();
    // Claim manual first, leaving capacity for exactly one scheduled worker and two queued.
    let claims = f.queue.claim_tasks().unwrap();
    let (task, token) = claims
        .iter()
        .find(|(t, _)| task_run_id(t).is_some())
        .unwrap()
        .clone();
    let manual_token = claims
        .iter()
        .find(|(t, _)| t.id == manual.id)
        .unwrap()
        .1
        .clone();
    let (arrived_tx, arrived) = oneshot::channel();
    let (release, release_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        request(&mut socket).await;
        arrived_tx.send(()).unwrap();
        release_rx.await.unwrap();
        reply(
            &mut socket,
            json!({"overall_summary":"paid current stage"}),
            "night-overview",
            50,
        )
        .await;
    });
    let queue = f.queue.clone();
    let executing = tokio::spawn(async move {
        queue.execute(task, token).await;
    });
    tokio::time::timeout(Duration::from_secs(10), arrived)
        .await
        .unwrap()
        .unwrap();
    f.queue
        .reconcile_schedules_at(ends + ChronoDuration::seconds(1))
        .unwrap();
    for (t, token) in &claims {
        assert!(
            !token.is_cancelled(),
            "window-end must not cancel any active HTTP token"
        );
        if task_run_id(t).is_none() {
            assert_eq!(
                f.store.get_queue_task(&t.id).unwrap().unwrap().status,
                "running"
            );
        }
    }
    let tasks = f.store.list_queue_tasks().unwrap();
    assert_eq!(
        tasks
            .iter()
            .filter(|t| task_run_id(t) == Some(run.id.as_str()) && t.status == "paused")
            .count(),
        2
    );
    assert!(!manual_token.is_cancelled());
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), executing)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    let saved = f.store.get_video("a").unwrap().unwrap();
    assert!(saved.overview.is_some());
    assert_eq!(saved.status, "paused");
    let r = f.store.get_schedule_run(&run.id).unwrap().unwrap();
    assert_eq!(r.status, "paused_window_end");
    assert_eq!(r.tokens_used, 50);
    assert_eq!(r.videos_failed, 0);
    assert!(r.ended_at.is_some());
    // Finishing a manual task does not get attributed to the closed scheduled run.
    f.queue
        .finish_execution(&manual, &manual_token, None)
        .unwrap();
    assert_eq!(
        f.store
            .get_schedule_run(&run.id)
            .unwrap()
            .unwrap()
            .videos_completed,
        0
    );
}

#[tokio::test]
async fn override_routing_applies_to_overview_detail_and_streaming_merge_and_counts_only_new_receipts(
) {
    let f = Fixture::new();
    f.video("a", "idle", 10.0);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let routing = configure_override(&f, &format!("http://{}/v1", listener.local_addr().unwrap()));
    let mut settings = f.store.load_settings();
    settings.model_routing.use_llm_merge = false;
    settings.prompts.use_llm_merge = false;
    f.store.save_settings(&settings).unwrap();
    let baseline = serde_json::to_value(&settings.model_routing).unwrap();
    let rule = f.rule(ScheduleRuleInput {
        override_model_enabled: true,
        override_routing: routing,
        override_vlm_workers: Some(2),
        ..input()
    });
    let run = f.scheduler.trigger_now(&rule.id).unwrap();
    let (task, token) = f.queue.claim_tasks().unwrap().remove(0);
    let server = tokio::spawn(async move {
        for (index, model) in ["night-overview", "night-detail", "night-merge"]
            .into_iter()
            .enumerate()
        {
            let (mut socket, _) = listener.accept().await.unwrap();
            let sent = request(&mut socket).await;
            assert_eq!(sent["model"], model);
            assert_eq!(sent["max_tokens"], 1234);
            match index {
                0=>reply(&mut socket,json!({"overall_summary":"paid overview","detail_segments":[{"start_sec":1.0,"end_sec":3.0,"label":"detail","reason":"visible text"}]}),model,100).await,
                1=>reply(&mut socket,json!({"detailed_description":"paid detail"}),model,200).await,
                _=>{
                    assert_eq!(sent["stream"],true);let content=json!({"enriched_summary":"paid merge"}).to_string();
                    let stream=format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",json!({"model":model,"choices":[{"delta":{"content":content},"finish_reason":"stop"}]}),json!({"choices":[],"usage":{"prompt_tokens":299,"completion_tokens":1,"total_tokens":300}}));
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",stream.len(),stream).as_bytes()).await.unwrap();
                }
            }
        }
    });
    let policy = f.queue.policy_for_task(&task).unwrap();
    let context = f.queue.context_for_task(&task, token.clone());
    let result = runtime::policy_scope(
        policy,
        runtime::scope(context, async {
            let overview = pipeline::run_stage_overview(&f.store, &settings, "a", |_| {}).await?;
            seed_detail_cache(&overview, &settings);
            pipeline::run_stage_detail_and_enrich(&f.store, &settings, "a", |_| {}).await
        }),
    )
    .await;
    f.queue
        .finish_execution(&task, &token, result.as_ref().err())
        .unwrap();
    let completed = result.unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(completed.status, "completed");
    assert_eq!(
        completed.overview.as_ref().unwrap().model_used,
        "night-overview"
    );
    assert_eq!(completed.detail_results[0].model_used, "night-detail");
    assert_eq!(
        completed.enriched.as_ref().unwrap().model_used,
        "night-merge"
    );
    let r = f.store.get_schedule_run(&run.id).unwrap().unwrap();
    assert_eq!(r.tokens_used, 600);
    assert!((r.estimated_cost_rmb - 0.006).abs() < 1e-9);
    assert_eq!(r.videos_completed, 1);
    assert_eq!(r.status, "completed");
    assert_eq!(
        serde_json::to_value(f.store.load_settings().model_routing).unwrap(),
        baseline
    );
    assert_eq!(
        f.store
            .get_queue_task(&task.id)
            .unwrap()
            .unwrap()
            .tokens_used,
        600
    );
}

#[test]
fn real_completion_order_resets_consecutive_failures_and_circuit_cancels_only_scheduled_run() {
    let f = Fixture::new();
    let mut settings = f.store.load_settings();
    settings.concurrency.max_vlm_workers = 5;
    f.store.save_settings(&settings).unwrap();
    for id in ["a", "b", "c", "d", "e", "manual"] {
        f.video(id, "idle", 10.0);
    }
    let manual = f
        .queue
        .enqueue(&["manual".into()], "full")
        .unwrap()
        .remove(0);
    let rule = f.rule(ScheduleRuleInput {
        consecutive_fail_limit: 2,
        ..input()
    });
    let run = f.scheduler.trigger_now(&rule.id).unwrap();
    let claims = f.queue.claim_tasks().unwrap();
    let scheduled: Vec<_> = claims
        .iter()
        .filter(|(t, _)| task_run_id(t).is_some())
        .collect();
    assert_eq!(scheduled.len(), 5);
    let fail = anyhow!("HTTP 401 invalid key");
    for (index, error) in [(2, Some(&fail)), (0, None), (1, Some(&fail))] {
        let (t, token) = scheduled[index];
        f.queue.finish_execution(t, token, error).unwrap();
    }
    let r = f.store.get_schedule_run(&run.id).unwrap().unwrap();
    assert_eq!(r.consecutive_fails, 1);
    assert_eq!(r.videos_failed, 2);
    assert_eq!(r.videos_completed, 1);
    assert_eq!(r.status, "running");
    let (t, token) = scheduled[3];
    f.queue.finish_execution(t, token, Some(&fail)).unwrap();
    let r = f.store.get_schedule_run(&run.id).unwrap().unwrap();
    assert_eq!(r.status, "tripped_circuit_breaker");
    assert_eq!(r.consecutive_fails, 2);
    assert!(scheduled[4].1.is_cancelled());
    let manual_claim = claims.iter().find(|(t, _)| t.id == manual.id).unwrap();
    assert!(!manual_claim.1.is_cancelled());
    assert_eq!(
        f.store.get_queue_task(&manual.id).unwrap().unwrap().status,
        "running"
    );
    f.queue
        .finish_execution(
            &scheduled[4].0,
            &scheduled[4].1,
            Some(&anyhow!("cancelled")),
        )
        .unwrap();
    let r = f.store.get_schedule_run(&run.id).unwrap().unwrap();
    assert_eq!(
        r.videos_failed, 3,
        "circuit cancellation is not an extra failure"
    );
    assert_eq!(r.consecutive_fails, 2);
}

#[test]
fn install_guard_scheduled_enqueue_disable_delete_and_manual_stop_are_scoped() {
    let f = Fixture::new();
    f.video("a", "idle", 1.0);
    f.video("b", "idle", 2.0);
    let r = f.rule(input());
    let guard = f.queue.begin_install().unwrap();
    assert!(f.scheduler.trigger_now(&r.id).is_err());
    assert!(f.store.list_schedule_runs(20).unwrap().is_empty());
    drop(guard);
    let manual = f.queue.enqueue(&["b".into()], "full").unwrap().remove(0);
    let run = f.scheduler.trigger_now(&r.id).unwrap();
    let claims = f.queue.claim_tasks().unwrap();
    f.scheduler.toggle_rule(&r.id, false).unwrap();
    assert!(
        claims.iter().all(|(_, token)| !token.is_cancelled()),
        "disable is a soft stop"
    );
    let scheduled = claims
        .iter()
        .find(|(t, _)| task_run_id(t).is_some())
        .unwrap();
    f.scheduler.delete_rule(&r.id).unwrap();
    assert!(f.store.get_schedule_rule(&r.id).unwrap().is_none());
    assert!(f.store.get_schedule_run(&run.id).unwrap().is_some());
    assert!(f.store.get_queue_task(&scheduled.0.id).unwrap().is_some());
    f.scheduler.stop_run(&run.id).unwrap();
    assert!(
        scheduled.1.is_cancelled(),
        "explicit stop may abort the live request"
    );
    let manual = claims.iter().find(|(t, _)| t.id == manual.id).unwrap();
    assert!(!manual.1.is_cancelled());
}

#[test]
fn persistent_window_key_deduplicates_restart_sleep_and_allows_other_rules_after_completion() {
    let f = Fixture::new();
    f.video("a", "idle", 10.0);
    let rule = f.rule(ScheduleRuleInput {
        days_of_week: vec![5],
        ..input()
    });
    let now = at(2030, 1, 4, 22, 30);
    assert_eq!(now.weekday().number_from_monday(), 5);
    f.scheduler.tick_at(now).unwrap();
    let first = f.store.list_schedule_runs(20).unwrap().remove(0);
    assert!(!first.manual_trigger);
    // New manager/store simulate a process restart; no in-memory last-window state survives.
    let reopened = Arc::new(AppStore::open(&f.root.0.join("data")).unwrap());
    let queue = QueueManager::new(reopened.clone()).unwrap();
    let scheduler = SchedulerManager::new(reopened.clone(), queue.clone(), None);
    scheduler.tick_at(now + ChronoDuration::hours(4)).unwrap();
    assert_eq!(reopened.list_schedule_runs(20).unwrap().len(), 1);
    for t in reopened.list_queue_tasks().unwrap() {
        reopened.set_queue_task_status(&t.id, "completed").unwrap();
        reopened.record_schedule_completion(&t.id).unwrap();
    }
    queue
        .reconcile_schedules_at(now + ChronoDuration::hours(4))
        .unwrap();
    f.video("b", "idle", 1.0);
    scheduler.tick_at(now + ChronoDuration::hours(5)).unwrap();
    assert_eq!(
        reopened.list_schedule_runs(20).unwrap().len(),
        1,
        "same window cannot be recreated after restart/completion"
    );
    let second = scheduler
        .upsert_rule(ScheduleRuleInput {
            name: "另一条规则".into(),
            days_of_week: vec![5],
            ..input()
        })
        .unwrap();
    scheduler.tick_at(now + ChronoDuration::hours(5)).unwrap();
    let runs = reopened.list_schedule_runs(20).unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().any(|r| r.rule_id == second.id));
    assert!(runs.iter().any(|r| r.rule_id == rule.id));
    // Wake after the next morning end: queued tasks pause, no catch-up duplicate for old windows.
    scheduler.tick_at(now + ChronoDuration::hours(9)).unwrap();
    assert!(reopened
        .list_schedule_runs(20)
        .unwrap()
        .iter()
        .all(|r| r.ended_at.is_some()));
}

#[test]
fn pause_all_or_installer_pause_does_not_report_an_unfinished_run_as_completed_or_resurrect_it() {
    let f = Fixture::new();
    f.video("a", "idle", 1.0);
    f.video("b", "idle", 2.0);
    let rule = f.rule(input());
    let run = f.scheduler.trigger_now(&rule.id).unwrap();
    let claims = f.queue.claim_tasks().unwrap();
    let guard = f.queue.begin_install().unwrap();
    for (task, token) in &claims {
        f.queue.control(&task.id, "pause").unwrap();
        assert!(token.is_cancelled());
        f.queue
            .finish_execution(task, token, Some(&anyhow!("用户暂停，断点已保存")))
            .unwrap();
    }
    let ended = f.store.get_schedule_run(&run.id).unwrap().unwrap();
    assert_eq!(ended.status, "stopped_manual");
    assert_eq!(ended.videos_completed, 0);
    assert_eq!(ended.videos_failed, 0);
    assert!(ended.ended_at.is_some());
    drop(guard);
    assert!(f.queue.claim_tasks().unwrap().is_empty());
    let task = &claims[0].0;
    let resumed = f.queue.control(&task.id, "resume").unwrap();
    assert_eq!(resumed.trigger_source, "manual");
    let new_claims = f.queue.claim_tasks().unwrap();
    assert_eq!(new_claims.len(), 1);
    assert!(!new_claims[0].1.is_cancelled());
    assert!(
        f.queue
            .policy_for_task(&new_claims[0].0)
            .unwrap()
            .graceful_stop
            .is_cancelled()
            == false
    );
}

#[test]
fn actual_video_completion_reaches_limit_but_queued_count_does_not_stop_before_dispatch() {
    let f = Fixture::new();
    f.video("a", "idle", 1.0);
    f.video("b", "idle", 2.0);
    let rule = f.rule(ScheduleRuleInput {
        max_videos_per_run: 1,
        ..input()
    });
    let run = f.scheduler.trigger_now(&rule.id).unwrap();
    assert_eq!(run.videos_queued, 1);
    assert_eq!(run.status, "running");
    let claims = f.queue.claim_tasks().unwrap();
    assert_eq!(claims.len(), 1);
    assert!(!claims[0].1.is_cancelled());
    f.queue
        .finish_execution(&claims[0].0, &claims[0].1, None)
        .unwrap();
    let ended = f.store.get_schedule_run(&run.id).unwrap().unwrap();
    assert_eq!(ended.videos_completed, 1);
    assert_eq!(ended.status, "paused_budget");
    assert!(ended.ended_at.is_some());
}

#[test]
fn a_deleted_folder_does_not_starve_a_later_valid_rule_in_the_same_window() {
    let f = Fixture::new();
    f.video("a", "idle", 1.0);
    let folder = f.root.0.join("removed-folder");
    fs::create_dir_all(&folder).unwrap();
    f.rule(ScheduleRuleInput {
        scope_kind: "folder".into(),
        scope_value: folder.to_string_lossy().into(),
        days_of_week: vec![5],
        ..input()
    });
    fs::remove_dir(&folder).unwrap();
    let valid = f.rule(ScheduleRuleInput {
        name: "Valid fallback rule".into(),
        days_of_week: vec![5],
        ..input()
    });
    assert!(
        f.scheduler.tick_at(at(2030, 1, 4, 22, 30)).is_err(),
        "the invalid rule error remains observable"
    );
    let runs = f.store.list_schedule_runs(20).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].rule_id, valid.id);
}

fn seed_detail_cache(record: &VideoRecord, settings: &AppSettings) {
    let root = Path::new(&record.output_dir).join("detail_segments");
    fs::create_dir_all(&root).unwrap();
    for segment in &record.overview.as_ref().unwrap().detail_segments {
        let mut hasher = DefaultHasher::new();
        segment.id.hash(&mut hasher);
        let artifacts = json!([
            (segment.start_sec - settings.detail_extraction.padding_sec).max(0.0),
            (segment.end_sec + settings.detail_extraction.padding_sec)
                .min(record.meta.as_ref().unwrap().duration),
            record.extraction.as_ref().unwrap().frames,
            record.extraction.as_ref().unwrap().contact_sheets
        ]);
        fs::write(root.join(format!("seg_{:016x}.json",hasher.finish())),serde_json::to_vec(&json!({"segment":segment,"config":settings.detail_extraction,"artifacts":artifacts})).unwrap()).unwrap();
    }
}
