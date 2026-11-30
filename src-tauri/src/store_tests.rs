use super::*;
use serde_json::json;

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("videoscan-store-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&p).unwrap();
        Self(fs::canonicalize(p).unwrap())
    }
    fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
fn record(id: &str, source: &Path, output: &Path, project: &str) -> VideoRecord {
    serde_json::from_value(json!({
        "id":id,"projectId":project,"filePath":storage::display_path(source),"filename":file_name(source),
        "outputDir":storage::display_path(output),"status":"idle","errorMessage":null,"meta":null,
        "extraction":null,"overview":null,"detailResults":[],"enriched":null,
        "createdAt":"2025-01-01T00:00:00Z","updatedAt":"2025-01-01T00:00:00Z"
    })).unwrap()
}
fn overview(tags: &[&str]) -> OverviewResult {
    serde_json::from_value(json!({
        "title":"视觉档案","overallSummary":"京都旅行","tags":tags,
        "timeline":[{"startSec":3.0,"endSec":8.0,"summary":"步行穿过竹林"}],
        "highlights":[{"startSec":9.0,"endSec":12.0,"title":"夕阳高光","reason":"金色晚霞"}],
        "detailSegments":[],"rawResponse":"{}","modelUsed":"test","usage":{"promptTokens":80,"completionTokens":20,"totalTokens":100},"elapsedMs":1
    })).unwrap()
}
fn frame(path: &Path) -> FrameItem {
    serde_json::from_value(json!({"index":1,"timestamp":4.0,"timecode":"00:04","path":storage::display_path(path),"filename":file_name(path),"score":1.0,"binScore":1.0,"kind":"hot","quality":{"sharpness":20.0,"luma":120.0,"contrast":20.0,"entropy":5.0},"note":""})).unwrap()
}
fn extraction(output: &Path) -> ExtractionResult {
    serde_json::from_value(json!({"outputDir":storage::display_path(output),"budget":1,"mode":"economy","sampleFps":5.0,"binSec":10.0,"bins":[],"frames":[serde_json::to_value(frame(&output.join("frames/001.jpg"))).unwrap()],"contactSheets":[storage::display_path(&output.join("contact_sheet.jpg"))],"sheetQuality":70,"hotBins":1,"coldBins":0,"candidates":1,"elapsedMs":1})).unwrap()
}
fn detail(output: &Path) -> SegmentDetailResult {
    serde_json::from_value(json!({"segmentId":"seg1","label":"店招细看","startSec":15.0,"endSec":20.0,"paddedStartSec":14.0,"paddedEndSec":21.0,"reason":"招牌","frames":[serde_json::to_value(frame(&output.join("detail_segments/seg_01/001.jpg"))).unwrap()],"contactSheets":[storage::display_path(&output.join("detail_segments/seg_01/detail_sheet.jpg"))],"detailedDescription":"人们经过茶馆门口","keyDetails":["木质茶馆店招"],"visibleText":["嵐山茶寮"],"objectsAndSubjects":["茶杯"],"extraTags":["茶馆"],"rawResponse":"{}","modelUsed":"test","usage":{"promptTokens":40,"completionTokens":10,"totalTokens":50},"elapsedMs":1})).unwrap()
}
fn project(store: &AppStore, name: &str) -> ProjectRecord {
    store
        .upsert_project(&ProjectInput {
            name: name.into(),
            ..Default::default()
        })
        .unwrap()
}

#[test]
fn schedule_task_extension_migration_is_idempotent_and_receipts_survive_stale_updates_and_restart()
{
    let tmp = TestDir::new();
    let source = tmp.join("legacy.mp4");
    put(&source, b"legacy schedule source");
    let video = record("legacy", &source, &tmp.join("work"), "default");
    let conn = Connection::open(tmp.join("videoscan.db")).unwrap();
    conn.execute_batch("CREATE TABLE task_queue(id TEXT PRIMARY KEY,video_id TEXT NOT NULL,project_id TEXT NOT NULL DEFAULT 'default',task_kind TEXT NOT NULL DEFAULT 'full',status TEXT NOT NULL DEFAULT 'queued',current_stage TEXT NOT NULL DEFAULT 'idle',progress REAL NOT NULL DEFAULT 0.0,position INTEGER NOT NULL DEFAULT 0,retry_count INTEGER NOT NULL DEFAULT 0,error_message TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);").unwrap();
    conn.execute("INSERT INTO task_queue(id,video_id,created_at,updated_at) VALUES('legacy-task','legacy','2026-01-01','2026-01-01')", []).unwrap();
    drop(conn);
    {
        let store = AppStore::open(&tmp.0).unwrap();
        store.upsert_video(&video).unwrap();
        let mut task = store.get_queue_task("legacy-task").unwrap().unwrap();
        assert_eq!(task.trigger_source, "manual");
        assert!(task.routing_override_json.is_none());
        assert_eq!(task.tokens_used, 0);
        task.routing_override_json =
            Some(serde_json::to_string(&ModelRoutingConfig::default()).unwrap());
        task.override_vlm_workers = Some(2);
        store.update_queue_task(&task).unwrap();
        store.record_task_usage(&task.id, 123, 0.25).unwrap();
        // This snapshot predates the receipt. Progress/completion must not reset billing.
        task.status = "completed".into();
        store.update_queue_task(&task).unwrap();
    }
    for _ in 0..2 {
        let store = AppStore::open(&tmp.0).unwrap();
        let task = store.get_queue_task("legacy-task").unwrap().unwrap();
        assert_eq!(task.tokens_used, 123);
        assert_eq!(task.estimated_cost_rmb, 0.25);
        assert_eq!(task.override_vlm_workers, Some(2));
        assert!(task.routing_override_json.is_some());
        assert_eq!(task.trigger_source, "manual");
        let wire = serde_json::to_value(task).unwrap();
        assert_eq!(wire["tokensUsed"], 123);
        assert!(wire.get("trigger_source").is_none());
    }
}

#[test]
fn tag_explorer_empty_selection_returns_only_two_tagged_assets_not_five_idle_assets() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    for index in 0..7 {
        let source = tmp.join(&format!("v{index}.mp4"));
        put(&source, format!("source {index}").as_bytes());
        let mut video = record(
            &format!("v{index}"),
            &source,
            &tmp.join(&format!("data/projects/v{index}")),
            "default",
        );
        if index == 5 {
            video.manual_tags = vec!["手动标签".into()];
        }
        if index == 6 {
            video.overview = Some(overview(&["模型标签"]));
            video.status = "completed".into();
        }
        store.upsert_video(&video).unwrap();
    }
    let result = store.filter_videos_by_tags(&[], "AND", None, None).unwrap();
    assert_eq!(result.len(), 2);
    assert!(result.iter().all(|r| !collect_all_tags(r).is_empty()));
    assert!(result.iter().all(|r| r.id == "v5" || r.id == "v6"));
    assert_eq!(store.list_videos(None, None).unwrap().len(), 7);
}

#[test]
fn legacy_schema_and_settings_migrate_idempotently_without_losing_records() {
    let tmp = TestDir::new();
    let source = tmp.join("source.mp4");
    put(&source, b"legacy video");
    let mut r = record("legacy", &source, &tmp.join("workspace/legacy"), "default");
    r.overview = Some(overview(&["海边"]));
    let mut old = serde_json::to_value(&r).unwrap();
    for key in [
        "projectId",
        "sourceFolder",
        "edgeHash",
        "coverPath",
        "starred",
        "manualTags",
        "exportedClips",
    ] {
        old.as_object_mut().unwrap().remove(key);
    }
    let conn = Connection::open(tmp.join("videoscan.db")).unwrap();
    conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE videos(id TEXT PRIMARY KEY,file_path TEXT UNIQUE NOT NULL,filename TEXT NOT NULL,status TEXT NOT NULL,record_json TEXT NOT NULL,search_text TEXT NOT NULL,updated_at TEXT NOT NULL); CREATE TABLE task_queue(id TEXT PRIMARY KEY,video_id TEXT NOT NULL,project_id TEXT NOT NULL DEFAULT 'default',task_kind TEXT NOT NULL DEFAULT 'full',status TEXT NOT NULL DEFAULT 'queued',current_stage TEXT NOT NULL DEFAULT 'idle',progress REAL NOT NULL DEFAULT 0.0,position INTEGER NOT NULL DEFAULT 0,retry_count INTEGER NOT NULL DEFAULT 0,error_message TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,FOREIGN KEY(video_id) REFERENCES videos(id) ON DELETE CASCADE);").unwrap();
    conn.execute("INSERT INTO settings VALUES('app_settings',?1)",[json!({"overviewModel":{"providerName":"旧供应商","baseUrl":"https://legacy.example/v1","apiKey":"secret","model":"legacy-model"}}).to_string()]).unwrap();
    conn.execute(
        "INSERT INTO videos VALUES(?1,?2,?3,'idle',?4,'',?5)",
        params![r.id, r.file_path, r.filename, old.to_string(), r.updated_at],
    )
    .unwrap();
    conn.execute("INSERT INTO task_queue(id,video_id,status,current_stage,progress,created_at,updated_at) VALUES('legacy-task','legacy','paused','overview',0.5,'2025-01-01','2025-01-01')", []).unwrap();
    drop(conn);
    for _ in 0..2 {
        let store = AppStore::open(&tmp.0).unwrap();
        let task = store.get_queue_task("legacy-task").unwrap().unwrap();
        assert_eq!(task.current_stage, "overview");
        assert_eq!(task.progress, 0.5);
        assert!(task.last_status_note.is_none());
        assert!(task.error_category.is_none());
        assert!(task.error_id.is_none());
        let restored = store.get_video("legacy").unwrap().unwrap();
        assert_eq!(restored.project_id, "default");
        assert_eq!(restored.overview.unwrap().rendered_prompt, "");
        assert_eq!(store.list_videos(Some("海边"), None).unwrap().len(), 1);
        assert_eq!(store.list_tags_summary(None, None).unwrap()[0].count, 1);
        let route = store.resolve_stage_route("overview").unwrap();
        assert_eq!(route.endpoint.base_url, "https://legacy.example/v1");
        assert_eq!(route.endpoint.api_key, "secret");
        assert_eq!(store.load_settings().concurrency.max_extract_workers, 2);
        let guard = store.lock().unwrap();
        assert_eq!(
            guard
                .conn()
                .unwrap()
                .query_row("SELECT count(*) FROM video_tags", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            guard
                .conn()
                .unwrap()
                .query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}

#[test]
fn bootstrap_custom_root_verified_migration_and_cleanup_protect_deliverables() {
    let tmp = TestDir::new();
    let app = tmp.join("app");
    let old = tmp.join("custom");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("bootstrap.json"),
        json!({"dataDir":storage::display_path(&old),"storageLayout":"by_project"}).to_string(),
    )
    .unwrap();
    let store = AppStore::from_bootstrap(&app).unwrap();
    assert_eq!(store.data_dir(), fs::canonicalize(&old).unwrap());
    let source = tmp.join("source.mp4");
    put(&source, b"source");
    let out = store.data_dir().join("projects/p/v");
    let mut r = record("v", &source, &out, "default");
    r.extraction = Some(extraction(&out));
    r.detail_results.push(detail(&out));
    r.cover_path = storage::display_path(&out.join("cover.jpg"));
    r.extraction
        .as_mut()
        .unwrap()
        .rejected_frames
        .push(frame(&out.join("rejected_frames/001.jpg")));
    r.extraction.as_mut().unwrap().cover_path = r.cover_path.clone();
    r.exported_clips.push(ExportedClip {
        id: "clip".into(),
        start_sec: 0.0,
        end_sec: 2.0,
        label: "片段".into(),
        path: storage::display_path(&out.join("exports/clip.mp4")),
        created_at: now(),
    });
    for file in [
        "frames/001.jpg",
        "rejected_frames/001.jpg",
        "detail_segments/seg_01/001.jpg",
        "detail_segments/seg_01/other.jpg",
        "detail_segments/seg_01/detail_sheet.jpg",
        "contact_sheet.jpg",
        "contact_sheet_02.jpg",
        "cover.jpg",
        "exports/clip.mp4",
        "report.md",
    ] {
        put(&out.join(file), b"retain or clean");
    }
    put(
        &out.join("selected.json"),
        &serde_json::to_vec(r.extraction.as_ref().unwrap()).unwrap(),
    );
    put(&out.join("report.json"), &serde_json::to_vec(&r).unwrap());
    put(&store.data_dir().join("bin/ffmpeg.exe"), b"binary");
    store.upsert_video(&r).unwrap();
    let mut settings = store.load_settings();
    settings.ffmpeg_path = storage::display_path(&store.data_dir().join("bin/ffmpeg.exe"));
    store.save_settings(&settings).unwrap();
    assert!(store.change_data_dir(&old.join("nested"), true).is_err());
    let new = tmp.join("moved");
    store.change_data_dir(&new, true).unwrap();
    let root = store.data_dir();
    let migrated = store.get_video("v").unwrap().unwrap();
    assert!(
        Path::new(&migrated.output_dir).starts_with(&root)
            || storage::normalized_path(Path::new(&migrated.output_dir))
                .starts_with(&storage::normalized_path(&root))
    );
    assert_eq!(migrated.file_path, r.file_path);
    assert!(migrated.extraction.as_ref().unwrap().frames[0]
        .path
        .contains("moved"));
    assert!(migrated.detail_results[0].contact_sheets[0].contains("moved"));
    assert!(migrated.exported_clips[0].path.contains("moved"));
    assert!(store.load_settings().ffmpeg_path.contains("moved"));
    assert_eq!(fs::read(root.join("bin/ffmpeg.exe")).unwrap(), b"binary");
    let manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(&migrated.output_dir).join("selected.json")).unwrap(),
    )
    .unwrap();
    assert!(manifest["frames"][0]["path"]
        .as_str()
        .unwrap()
        .contains("moved"));
    let cleanup = store.cleanup_intermediate_frames(None).unwrap();
    assert_eq!(cleanup.deleted_files, 3);
    assert!(cleanup.freed_bytes > 0);
    let output = Path::new(&migrated.output_dir);
    for file in [
        "contact_sheet.jpg",
        "contact_sheet_02.jpg",
        "cover.jpg",
        "detail_segments/seg_01/detail_sheet.jpg",
        "detail_segments/seg_01/other.jpg",
        "exports/clip.mp4",
        "report.md",
        "report.json",
        "selected.json",
    ] {
        assert!(
            output.join(file).is_file(),
            "protected file missing: {file}"
        );
    }
    assert!(store.db_path().is_file());
    assert!(old.join("videoscan.db").is_file());
    assert!(out.join("frames/001.jpg").is_file());
    let bootstrap: BootstrapConfig =
        serde_json::from_slice(&fs::read(app.join("bootstrap.json")).unwrap()).unwrap();
    assert_eq!(
        storage::normalized_path(Path::new(&bootstrap.data_dir)),
        storage::normalized_path(&new)
    );
    drop(store);
    let reopened = AppStore::from_bootstrap(&app).unwrap();
    assert!(reopened.get_video("v").unwrap().is_some());
    let stats = reopened.get_storage_stats().unwrap();
    assert!(
        stats.database_bytes > 0
            && stats.sheets_bytes > 0
            && stats.covers_bytes > 0
            && stats.reports_bytes > 0
    );
    assert_eq!(
        stats.total_bytes,
        stats.frames_bytes
            + stats.detail_frames_bytes
            + stats.rejected_frames_bytes
            + stats.sheets_bytes
            + stats.covers_bytes
            + stats.exports_bytes
            + stats.database_bytes
            + stats.reports_bytes
            + stats.other_bytes
    );
}

#[test]
fn directory_switch_failure_keeps_live_database_and_non_migration_carries_only_configuration() {
    let tmp = TestDir::new();
    let app = tmp.join("app");
    let store = AppStore::from_bootstrap(&app).unwrap();
    let original = store.data_dir();
    let source = tmp.join("source.mp4");
    put(&source, b"video");
    store
        .upsert_video(&record(
            "v",
            &source,
            &original.join("projects/v"),
            "default",
        ))
        .unwrap();
    let nonempty = tmp.join("nonempty");
    put(&nonempty.join("existing.txt"), b"do not replace");
    assert!(store.change_data_dir(&nonempty, true).is_err());
    assert_eq!(
        fs::read(nonempty.join("existing.txt")).unwrap(),
        b"do not replace"
    );
    // Force the final bootstrap publication to fail after files and a new DB have been prepared.
    fs::remove_file(app.join("bootstrap.json")).unwrap();
    fs::create_dir(app.join("bootstrap.json")).unwrap();
    assert!(store
        .change_data_dir(&tmp.join("rolled-back"), true)
        .is_err());
    assert_eq!(store.data_dir(), original);
    assert!(store.get_video("v").unwrap().is_some());
    store.toggle_video_star("v", true).unwrap();
    fs::remove_dir(app.join("bootstrap.json")).unwrap();
    let mut settings = store.load_settings();
    settings.appearance.theme = "light".into();
    store.save_settings(&settings).unwrap();
    store.change_data_dir(&tmp.join("fresh"), false).unwrap();
    assert!(store.get_video("v").unwrap().is_none());
    assert_eq!(store.load_settings().appearance.theme, "light");
    assert!(original.join("videoscan.db").is_file());
    assert!(!store.load_settings().workspace_dir.contains("app/data"));
}

#[test]
fn fingerprint_import_duplicates_and_relocation_preserve_paid_analysis() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let p = project(&store, "旅途");
    let first = tmp.join("sources/a.mp4");
    let bytes = vec![7_u8; 150_000];
    put(&first, &bytes);
    let imported = store
        .import_videos(&[storage::display_path(&first)], &p.id, false)
        .unwrap();
    assert_eq!(imported.imported.len(), 1);
    let mut r = imported.imported[0].clone();
    r.overview = Some(overview(&["保留成果"]));
    r.starred = true;
    store.upsert_video(&r).unwrap();
    assert_eq!(
        store
            .import_videos(&[storage::display_path(&first)], &p.id, false)
            .unwrap()
            .skipped_duplicates
            .len(),
        1
    );
    let copy = tmp.join("sources/copy.mp4");
    put(&copy, &bytes);
    assert_eq!(
        store
            .import_videos(&[storage::display_path(&copy)], &p.id, false)
            .unwrap()
            .skipped_duplicates
            .len(),
        1
    );
    fs::remove_file(copy).unwrap();
    let moved = tmp.join("relocated/new.mp4");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::rename(&first, &moved).unwrap();
    let result = store
        .import_videos(&[storage::display_path(&moved)], "default", false)
        .unwrap();
    assert_eq!(result.relocated.len(), 1);
    let restored = &result.relocated[0];
    assert_eq!(restored.id, r.id);
    assert_eq!(restored.project_id, p.id);
    assert!(restored.starred);
    assert_eq!(restored.overview.as_ref().unwrap().usage.total_tokens, 100);
    assert_eq!(restored.edge_hash, compute_edge_hash(&moved).unwrap());
    assert!(store.get_video_by_path(&r.file_path).unwrap().is_none());
    let changed = tmp.join("different.mp4");
    let mut different = bytes.clone();
    different[0] = 9;
    put(&changed, &different);
    assert_ne!(
        compute_edge_hash(&moved).unwrap(),
        compute_edge_hash(&changed).unwrap()
    );
    assert_eq!(store.list_videos(None, None).unwrap().len(), 1);
}

#[test]
fn projects_tags_and_search_indexes_stay_in_sync_through_edit_merge_rename_delete() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let p = project(&store, "项目甲");
    let q = project(&store, "项目乙");
    for (id, project, tags) in [
        ("a", &p.id, vec!["同义甲", "蓝色"]),
        ("b", &p.id, vec!["同义乙"]),
        ("c", &q.id, vec!["同义甲", "蓝色"]),
    ] {
        let mut r = record(
            id,
            &tmp.join(&format!("{id}.mp4")),
            &store.data_dir().join(id),
            project,
        );
        r.overview = Some(overview(&tags));
        r.overview.as_mut().unwrap().estimated_cost_rmb = 0.25;
        r.meta = Some(VideoMeta {
            width: 100,
            height: 100,
            fps: 25.0,
            duration: 30.0,
            codec: "h264".into(),
            pix_fmt: String::new(),
            profile: String::new(),
            audio_codec: String::new(),
            size_mb: 1.0,
        });
        r.source_folder = storage::display_path(&tmp.join("sources"));
        store.upsert_video(&r).unwrap();
    }
    let both = vec!["同义甲".into(), "蓝色".into()];
    assert_eq!(
        store
            .filter_videos_by_tags(&both, "AND", Some(&p.id), None)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .filter_videos_by_tags(&["同义甲".into(), "同义乙".into()], "OR", Some(&p.id), None)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        store
            .merge_tags(&["同义甲".into(), "同义乙".into()], "合并目标")
            .unwrap(),
        3
    );
    assert!(store.list_videos(Some("同义甲"), None).unwrap().is_empty());
    assert_eq!(store.list_videos(Some("合并目标"), None).unwrap().len(), 3);
    {
        let inner = store.lock().unwrap();
        let conn = inner.conn().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM video_tags WHERE tag='合并目标'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            3
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM videos WHERE search_text LIKE '%同义甲%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
    assert_eq!(store.rename_tag("合并目标", "新标签").unwrap(), 3);
    assert_eq!(store.delete_tag("新标签").unwrap(), 3);
    assert!(store.list_videos(Some("新标签"), None).unwrap().is_empty());
    store.update_video_tags("a", &["自定义".into()]).unwrap();
    assert!(store
        .list_videos(None, Some("蓝色"))
        .unwrap()
        .iter()
        .all(|r| r.id != "a"));
    let summary = store
        .list_projects()
        .unwrap()
        .into_iter()
        .find(|s| s.project.id == p.id)
        .unwrap();
    assert_eq!(summary.video_count, 2);
    assert_eq!(summary.total_duration_sec, 60.0);
    assert_eq!(summary.total_tokens, 200);
    assert_eq!(summary.estimated_cost_rmb, 0.5);
    store.delete_project(&p.id, Some(&q.id)).unwrap();
    assert!(store.get_project(&p.id).unwrap().is_none());
    assert_eq!(store.get_video("a").unwrap().unwrap().project_id, q.id);
    assert!(store.delete_project("default", None).is_err());
}

#[test]
fn global_search_returns_ocr_and_moments_with_seek_times_and_scopes() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let out = store.data_dir().join("projects/v");
    let mut r = record("v", &tmp.join("v.mp4"), &out, "default");
    r.overview = Some(overview(&["旅行"]));
    r.detail_results.push(detail(&out));
    store.upsert_video(&r).unwrap();
    let ocr = store.global_search("嵐山茶寮", "all").unwrap();
    assert_eq!(ocr.videos.len(), 1);
    assert_eq!(ocr.ocr_hits.len(), 1);
    assert_eq!(ocr.ocr_hits[0].timestamp_sec, 15.0);
    assert_eq!(ocr.moment_hits[0].kind, "detail");
    assert_eq!(ocr.moment_hits[0].end_sec, 20.0);
    let timeline = store.global_search("竹林", "moments").unwrap();
    assert_eq!(timeline.moment_hits.len(), 1);
    assert_eq!(timeline.moment_hits[0].start_sec, 3.0);
    assert!(timeline.videos.is_empty() && timeline.ocr_hits.is_empty());
    assert_eq!(
        store.global_search("晚霞", "all").unwrap().moment_hits[0].kind,
        "highlight"
    );
    let scoped = store.global_search("嵐山茶寮", "ocr").unwrap();
    assert_eq!(scoped.ocr_hits.len(), 1);
    assert!(scoped.videos.is_empty() && scoped.moment_hits.is_empty());
    assert!(store.global_search("  ", "all").unwrap().videos.is_empty());
    assert!(store.global_search("x", "invalid").is_err());
}

#[test]
fn durable_queue_reorder_recovery_retry_and_fk_cascades() {
    let tmp = TestDir::new();
    let root = tmp.join("data");
    let store = AppStore::open(&root).unwrap();
    for id in ["a", "b", "c"] {
        store
            .upsert_video(&record(
                id,
                &tmp.join(&format!("{id}.mp4")),
                &store.data_dir().join(id),
                "default",
            ))
            .unwrap();
    }
    let ids = vec!["a".into(), "b".into(), "c".into()];
    let tasks = store.enqueue_tasks(&ids, "full").unwrap();
    assert_eq!(tasks.len(), 3);
    assert_eq!(store.enqueue_tasks(&ids, "full").unwrap().len(), 3);
    assert_eq!(store.list_queue_tasks().unwrap().len(), 3);
    assert!(store
        .enqueue_tasks(&["a".into(), "missing".into()], "detail")
        .is_err());
    assert_eq!(store.list_queue_tasks().unwrap().len(), 3);
    let order = |tasks: Vec<QueueTask>| tasks.into_iter().map(|t| t.video_id).collect::<Vec<_>>();
    assert_eq!(
        order(store.reorder_queue_task(&tasks[2].id, "up").unwrap()),
        vec!["a", "c", "b"]
    );
    assert_eq!(
        order(store.reorder_queue_task(&tasks[0].id, "down").unwrap()),
        vec!["c", "a", "b"]
    );
    assert_eq!(
        order(store.reorder_queue_task(&tasks[1].id, "top").unwrap()),
        vec!["b", "c", "a"]
    );
    let mut task = store.get_queue_task(&tasks[1].id).unwrap().unwrap();
    task.status = "running".into();
    task.current_stage = "overview".into();
    task.progress = 0.5;
    store.update_queue_task(&task).unwrap();
    assert!(store.reorder_queue_task(&task.id, "up").is_err());
    drop(store);
    let store = AppStore::open(&root).unwrap();
    assert_eq!(
        order(store.list_queue_tasks().unwrap()),
        vec!["b", "c", "a"]
    );
    assert_eq!(store.recover_queue().unwrap(), 1);
    assert_eq!(store.recover_queue().unwrap(), 0);
    let recovered = store.get_queue_task(&task.id).unwrap().unwrap();
    assert_eq!(recovered.status, "paused");
    assert_eq!(recovered.current_stage, "overview");
    assert_eq!(recovered.progress, 0.5);
    let mut r = store.get_video("b").unwrap().unwrap();
    r.overview = Some(overview(&["付费成果"]));
    store.upsert_video(&r).unwrap();
    store.set_queue_task_status(&task.id, "failed").unwrap();
    let retried = store.retry_queue_task(&task.id).unwrap();
    assert_eq!(retried.current_stage, "detail");
    assert_eq!(retried.retry_count, 1);
    assert_eq!(retried.status, "queued");
    assert_eq!(
        store
            .get_video("b")
            .unwrap()
            .unwrap()
            .overview
            .unwrap()
            .usage
            .total_tokens,
        100
    );
    store.set_queue_task_status(&task.id, "completed").unwrap();
    assert_eq!(store.clear_completed_tasks().unwrap(), 1);
    let chat = ChatMessage {
        id: "chat".into(),
        video_id: "a".into(),
        role: "user".into(),
        content: "问题".into(),
        reasoning_content: String::new(),
        citations: Vec::new(),
        created_at: now(),
    };
    store.save_chat_message(&chat).unwrap();
    store.update_video_tags("a", &["标签".into()]).unwrap();
    store.delete_video("a", false).unwrap();
    assert!(store.list_video_chats("a").unwrap().is_empty());
    assert!(store
        .list_queue_tasks()
        .unwrap()
        .iter()
        .all(|t| t.video_id != "a"));
    let inner = store.lock().unwrap();
    assert_eq!(
        inner
            .conn()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM video_tags WHERE video_id='a'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn provider_routes_resolve_endpoint_headers_and_pricing_and_guard_deleted_references() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let mut provider = ProviderConfig {
        id: "custom".into(),
        name: "独立供应商".into(),
        base_url: "http://localhost:1234/v1/".into(),
        models: vec!["vision".into(), "text".into()],
        price_per_million_rmb: 8.0,
        ..Default::default()
    };
    provider.headers.insert("x-app".into(), "videoscan".into());
    let saved = store.upsert_provider(&provider).unwrap();
    assert_eq!(saved.base_url, "http://localhost:1234/v1");
    let route = StageModelRoute {
        provider_id: saved.id.clone(),
        model: "vision".into(),
        ..Default::default()
    };
    let resolved = store.resolve_route(&route).unwrap();
    assert_eq!(resolved.endpoint.base_url, saved.base_url);
    assert_eq!(resolved.provider.headers["x-app"], "videoscan");
    assert_eq!(resolved.estimate_cost(250_000), 2.0);
    let mut settings = store.load_settings();
    settings.model_routing.detail = route.clone();
    store.save_settings(&settings).unwrap();
    assert_eq!(
        store.resolve_stage_route("detail").unwrap().endpoint.model,
        "vision"
    );
    assert!(store.delete_provider(&saved.id).is_err());
    provider.enabled = false;
    store.upsert_provider(&provider).unwrap();
    assert!(store.resolve_route(&route).is_err());
    settings.model_routing.detail = settings.model_routing.overview.clone();
    store.save_settings(&settings).unwrap();
    store.delete_provider(&saved.id).unwrap();
    assert!(store.resolve_route(&route).is_err());
    let mut invalid = ProviderConfig {
        name: "invalid".into(),
        base_url: "file:///tmp/key".into(),
        ..Default::default()
    };
    assert!(store.upsert_provider(&invalid).is_err());
    invalid.base_url = "https://valid.example/v1".into();
    invalid.price_per_million_rmb = -1.0;
    assert!(store.upsert_provider(&invalid).is_err());
}

#[test]
fn chats_and_custom_presets_persist_update_and_clear_without_editing_builtins() {
    let tmp = TestDir::new();
    let root = tmp.join("data");
    let store = AppStore::open(&root).unwrap();
    store
        .upsert_video(&record(
            "v",
            &tmp.join("v.mp4"),
            &root.join("projects/v"),
            "default",
        ))
        .unwrap();
    let mut message = ChatMessage {
        id: "m".into(),
        video_id: "v".into(),
        role: "assistant".into(),
        content: "请看[00:15]".into(),
        reasoning_content: String::new(),
        citations: vec![ChatCitation {
            sec: 15.0,
            label: "店招".into(),
        }],
        created_at: now(),
    };
    store.save_chat_message(&message).unwrap();
    message.content = "更新后的回答".into();
    store.save_chat_message(&message).unwrap();
    assert_eq!(store.list_video_chats("v").unwrap().len(), 1);
    assert_eq!(
        store.list_video_chats("v").unwrap()[0].citations[0].sec,
        15.0
    );
    let mut preset = default_prompt_presets().remove(0);
    assert!(store.save_custom_preset(&preset).is_err());
    assert!(store.delete_custom_preset("general").is_err());
    preset.id = "custom".into();
    preset.name = "自定义预设".into();
    store.save_custom_preset(&preset).unwrap();
    let p = store
        .upsert_project(&ProjectInput {
            name: "项目".into(),
            default_preset_id: "custom".into(),
            ..Default::default()
        })
        .unwrap();
    drop(store);
    let store = AppStore::open(&root).unwrap();
    assert_eq!(store.get_prompt_presets().unwrap().len(), 4);
    assert_eq!(
        store.list_video_chats("v").unwrap()[0].content,
        "更新后的回答"
    );
    store.delete_custom_preset("custom").unwrap();
    assert_eq!(
        store.get_project(&p.id).unwrap().unwrap().default_preset_id,
        "general"
    );
    store.clear_video_chats("v").unwrap();
    assert!(store.list_video_chats("v").unwrap().is_empty());
}

#[test]
fn zip_backup_contains_consistent_database_configuration_tags_and_reports() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let output = store.data_dir().join("projects/v");
    let mut r = record("v", &tmp.join("v.mp4"), &output, "default");
    r.overview = Some(overview(&["档案标签"]));
    store.upsert_video(&r).unwrap();
    put(&output.join("selected.json"), b"{}");
    let destination = tmp.join("exports/backup.zip");
    store.export_data_backup(&destination).unwrap();
    let mut archive = zip::ZipArchive::new(fs::File::open(&destination).unwrap()).unwrap();
    for name in [
        "videoscan.db",
        "config/settings.json",
        "config/providers.json",
        "projects.json",
        "tags.json",
        "prompt_presets.json",
        "reports/00001_v/report.json",
        "reports/00001_v/report.md",
        "reports/00001_v/selected.json",
    ] {
        assert!(archive.by_name(name).is_ok(), "missing zip entry {name}");
    }
    let mut report = String::new();
    std::io::Read::read_to_string(
        &mut archive.by_name("reports/00001_v/report.md").unwrap(),
        &mut report,
    )
    .unwrap();
    assert!(report.contains("视觉档案") && report.contains("档案标签"));
    let mut db = Vec::new();
    std::io::Read::read_to_end(&mut archive.by_name("videoscan.db").unwrap(), &mut db).unwrap();
    let restored = tmp.join("restored/videoscan.db");
    put(&restored, &db);
    let restored = AppStore::open(restored.parent().unwrap()).unwrap();
    assert_eq!(
        restored.list_videos(None, Some("档案标签")).unwrap().len(),
        1
    );
    assert!(store.export_data_backup(&store.db_path()).is_err());
}

#[test]
fn cleanup_preserves_frames_used_as_cover_and_rejects_external_artifact_deletion() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let output = store.data_dir().join("projects/v");
    let mut r = record("v", &tmp.join("v.mp4"), &output, "default");
    put(&output.join("frames/001.jpg"), b"cover");
    put(&output.join("frames/002.jpg"), b"rebuild");
    put(&output.join("preview_proxy.mp4"), b"rebuild proxy");
    put(&output.join("contact_sheet.jpg"), b"keep sheet");
    put(&output.join("report.md"), b"keep report");
    r.cover_path = storage::display_path(&output.join("frames/001.jpg"));
    store.upsert_video(&r).unwrap();
    assert_eq!(
        store
            .cleanup_intermediate_frames(None)
            .unwrap()
            .deleted_files,
        2
    );
    assert!(!output.join("preview_proxy.mp4").exists());
    assert!(output.join("contact_sheet.jpg").is_file());
    assert!(output.join("report.md").is_file());
    assert!(output.join("frames/001.jpg").exists());
    r.output_dir = storage::display_path(&tmp.join("outside"));
    put(&tmp.join("outside/report.md"), b"protected outside");
    store.upsert_video(&r).unwrap();
    assert!(store.delete_video("v", true).is_err());
    assert!(tmp.join("outside/report.md").is_file());
    assert!(store.get_video("v").unwrap().is_some());
}

#[test]
fn queue_progress_is_one_row_and_cannot_change_a_paused_or_deleted_task() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    for id in ["a", "b"] {
        store
            .upsert_video(&record(
                id,
                &tmp.join(&format!("{id}.mp4")),
                &store.data_dir().join(id),
                "default",
            ))
            .unwrap();
    }
    let tasks = store
        .enqueue_tasks(&["a".into(), "b".into()], "full")
        .unwrap();
    let mut running = tasks[0].clone();
    running.status = "running".into();
    running.error_category = Some("network".into());
    running.error_id = Some("reserved-diagnostic-id".into());
    store.update_queue_task(&running).unwrap();
    assert!(store
        .update_task_progress(&running.id, "overview", 0.42, Some("HTTP 429 等待重试"))
        .unwrap());
    let updated = store.get_queue_task(&running.id).unwrap().unwrap();
    assert_eq!(updated.progress, 0.42);
    assert_eq!(
        updated.last_status_note.as_deref(),
        Some("HTTP 429 等待重试")
    );
    assert_eq!(updated.error_category.as_deref(), Some("network"));
    assert_eq!(updated.error_id.as_deref(), Some("reserved-diagnostic-id"));
    assert_eq!(
        serde_json::to_value(store.get_queue_task(&tasks[1].id).unwrap().unwrap()).unwrap(),
        serde_json::to_value(&tasks[1]).unwrap()
    );
    assert!(!store
        .update_task_progress(&tasks[1].id, "detail", 0.8, None)
        .unwrap());
    let paused = store.set_queue_task_status(&running.id, "paused").unwrap();
    assert!(!store
        .update_task_progress(&running.id, "detail", 0.8, None)
        .unwrap());
    assert_eq!(
        serde_json::to_value(store.get_queue_task(&running.id).unwrap().unwrap()).unwrap(),
        serde_json::to_value(&paused).unwrap()
    );
    let retried = store.retry_queue_task(&running.id).unwrap();
    assert!(retried.last_status_note.is_none());
    assert!(retried.error_category.is_none());
    assert!(retried.error_id.is_none());
    store.delete_video("a", false).unwrap();
    assert!(!store
        .update_task_progress(&running.id, "detail", 0.8, None)
        .unwrap());
    assert!(store.get_queue_task(&running.id).unwrap().is_none());
}

#[test]
fn stale_worker_writes_preserve_project_moves_and_cannot_resurrect_deleted_videos() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let origin = project(&store, "原项目");
    let target = project(&store, "目标项目");
    let mut stale = record(
        "a",
        &tmp.join("a.mp4"),
        &store.data_dir().join("a"),
        &origin.id,
    );
    store.upsert_video(&stale).unwrap();
    let mut stale_task = store
        .enqueue_tasks(&["a".into()], "full")
        .unwrap()
        .remove(0);
    store
        .move_videos_to_project(&["a".into()], &target.id)
        .unwrap();
    store.delete_project(&origin.id, None).unwrap();
    stale.status = "completed".into();
    stale.overview = Some(overview(&["付费分析成果"]));
    store.upsert_video(&stale).unwrap();
    stale_task.status = "completed".into();
    store.update_queue_task(&stale_task).unwrap();
    let current = store.get_video("a").unwrap().unwrap();
    assert_eq!(current.project_id, target.id);
    assert_eq!(current.overview.unwrap().usage.total_tokens, 100);
    assert_eq!(
        store
            .get_queue_task(&stale_task.id)
            .unwrap()
            .unwrap()
            .project_id,
        target.id
    );
    store.delete_video("a", false).unwrap();
    assert!(store.upsert_video(&stale).is_err());
    assert!(store.update_queue_task(&stale_task).is_err());
    assert!(store.get_video("a").unwrap().is_none());
    assert!(store.list_queue_tasks().unwrap().is_empty());
}

#[test]
fn conditional_cover_and_metadata_patches_preserve_concurrent_analysis_and_reject_stale_paths() {
    let tmp = TestDir::new();
    let store = AppStore::open(&tmp.join("data")).unwrap();
    let p = project(&store, "正在分析的项目");
    let mut current = record("v", &tmp.join("v.mp4"), &store.data_dir().join("v"), &p.id);
    current.status = "overviewing".into();
    current.overview = Some(overview(&["分析中保存的成果"]));
    store.upsert_video(&current).unwrap();
    let meta: VideoMeta = serde_json::from_value(
        json!({"width":1920,"height":1080,"fps":25.0,"duration":2.0,"codec":"h264","sizeMb":1.0}),
    )
    .unwrap();
    let cover = storage::display_path(&Path::new(&current.output_dir).join("cover.jpg"));
    assert!(!store
        .patch_video_cover_if_current("v", "stale-source", &current.output_dir, &cover)
        .unwrap());
    assert!(!store
        .patch_video_cover_if_current("v", &current.file_path, "stale-output", &cover)
        .unwrap());
    assert!(!store
        .patch_video_metadata_if_current("v", "stale-source", &meta)
        .unwrap());
    assert!(store
        .patch_video_cover_if_current("v", &current.file_path, &current.output_dir, &cover)
        .unwrap());
    assert!(store
        .patch_video_metadata_if_current("v", &current.file_path, &meta)
        .unwrap());
    current.cover_path = cover.clone();
    current.meta = Some(meta.clone());
    let patched = store.get_video("v").unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&patched).unwrap(),
        serde_json::to_value(&current).unwrap()
    );
    {
        let inner = store.lock().unwrap();
        assert_eq!(
            inner
                .conn()
                .unwrap()
                .query_row("SELECT cover_path FROM videos WHERE id='v'", [], |r| r
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
            cover
        );
    }
    store.delete_video("v", false).unwrap();
    assert!(!store
        .patch_video_cover_if_current("v", &current.file_path, &current.output_dir, &cover)
        .unwrap());
    assert!(!store
        .patch_video_metadata_if_current("v", &current.file_path, &meta)
        .unwrap());
    assert!(store.get_video("v").unwrap().is_none());
}
