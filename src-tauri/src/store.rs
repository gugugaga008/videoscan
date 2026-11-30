//! SQLite persistence and the public data-layer API. Filesystem operations live in storage.rs.
use crate::frame_picker::{fmt_clock, is_video_file};
use crate::models::*;
use anyhow::{anyhow, bail, ensure, Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use uuid::Uuid;
use walkdir::WalkDir;

#[path = "storage.rs"]
mod storage;
pub use storage::compute_edge_hash;

pub struct AppStore {
    // Connection and location must change together; a directory switch holds this lock throughout.
    inner: Mutex<StoreInner>,
}
struct StoreInner {
    conn: Option<Connection>,
    db_path: PathBuf,
    bootstrap_dir: Option<PathBuf>,
    // A late worker may still hold a pre-delete snapshot. Never allow that ID to be inserted again.
    deleted_video_ids: BTreeSet<String>,
}
impl StoreInner {
    fn conn(&self) -> Result<&Connection> {
        self.conn
            .as_ref()
            .context("数据库连接暂不可用，请重新打开数据目录")
    }
    fn data_dir(&self) -> &Path {
        self.db_path.parent().unwrap_or_else(|| Path::new("."))
    }
}
fn now() -> String {
    Utc::now().to_rfc3339()
}

impl AppStore {
    /// Opens a data root directly, retaining the pre-v1 API used by tests and embedded clients.
    pub fn open(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        let root = fs::canonicalize(data_dir)?;
        let db_path = root.join("videoscan.db");
        let conn = open_connection(&db_path)?;
        Ok(Self {
            inner: Mutex::new(StoreInner {
                conn: Some(conn),
                db_path,
                bootstrap_dir: None,
                deleted_video_ids: BTreeSet::new(),
            }),
        })
    }
    fn lock(&self) -> Result<MutexGuard<'_, StoreInner>> {
        self.inner
            .lock()
            .map_err(|_| anyhow!("数据库锁已损坏，请重新启动应用"))
    }
    /// Diagnostic SQL stays behind the store lock, so a data-directory switch cannot
    /// invalidate a borrowed connection. The closure cannot leak that borrow.
    pub(crate) fn with_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let inner = self.lock()?;
        operation(inner.conn()?)
    }
    pub fn data_dir(&self) -> PathBuf {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data_dir()
            .to_path_buf()
    }
    pub fn db_path(&self) -> PathBuf {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .db_path
            .clone()
    }
    pub fn default_workspace_dir(&self) -> PathBuf {
        self.data_dir().join("projects")
    }
    pub fn load_settings(&self) -> AppSettings {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = inner.conn().and_then(read_settings).unwrap_or_default();
        apply_location(&mut s, inner.data_dir());
        s
    }
    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let inner = self.lock()?;
        let mut s = settings.clone();
        ensure!(
            (1..=6).contains(&s.concurrency.max_extract_workers),
            "抽帧并发数须为 1–6"
        );
        ensure!(
            (1..=10).contains(&s.concurrency.max_vlm_workers),
            "模型并发数须为 1–10"
        );
        ensure!(s.concurrency.max_retries <= 5, "重试次数须为 0–5");
        ensure!(
            matches!(s.storage.storage_layout.as_str(), "by_project" | "flat"),
            "不支持的存储布局"
        );
        // Directory changes must pass through change_data_dir; never trust a stale UI pointer.
        apply_location(&mut s, inner.data_dir());
        if let Some(dir) = &inner.bootstrap_dir {
            storage::write_bootstrap(
                dir,
                &BootstrapConfig {
                    data_dir: s.storage.data_dir.clone(),
                    storage_layout: s.storage.storage_layout.clone(),
                },
            )?;
        }
        write_settings(inner.conn()?, &s)
    }
    pub fn upsert_video(&self, record: &VideoRecord) -> Result<()> {
        let inner = self.lock()?;
        ensure!(
            !inner.deleted_video_ids.contains(&record.id),
            "视频已删除，拒绝写回过期分析结果：{}",
            record.id
        );
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut record = record.clone();
        if let Some(current) = get_video_conn(&tx, &record.id)? {
            // Project moves own this field. Pipeline snapshots must retain the latest assignment.
            record.project_id = current.project_id;
            if record.cover_path.is_empty() {
                record.cover_path = current.cover_path;
            }
        }
        upsert_video_conn(&tx, &record)?;
        tx.commit()?;
        Ok(())
    }
    /// Metadata probes may finish after dispatch; patch just the probed value on the same source.
    pub fn patch_video_metadata_if_current(
        &self,
        id: &str,
        expected_file_path: &str,
        meta: &VideoMeta,
    ) -> Result<bool> {
        let inner = self.lock()?;
        Ok(inner.conn()?.execute(
            "UPDATE videos SET record_json=json_set(record_json,'$.meta',json(?3)) WHERE id=?1 AND file_path=?2",
            params![id, expected_file_path, serde_json::to_string(meta)?],
        )? == 1)
    }
    /// Cover workers only own the cover fields, never a cached copy of pipeline state.
    pub fn patch_video_cover_if_current(
        &self,
        video_id: &str,
        expected_file_path: &str,
        expected_output_dir: &str,
        cover_path: &str,
    ) -> Result<bool> {
        let inner = self.lock()?;
        Ok(inner.conn()?.execute(
            "UPDATE videos SET cover_path=?4,record_json=json_set(record_json,'$.coverPath',?4) WHERE id=?1 AND file_path=?2 AND json_extract(record_json,'$.outputDir')=?3",
            params![video_id, expected_file_path, expected_output_dir, cover_path],
        )? == 1)
    }
    pub fn get_video(&self, id: &str) -> Result<Option<VideoRecord>> {
        let inner = self.lock()?;
        get_video_conn(inner.conn()?, id)
    }
    pub fn get_video_by_path(&self, file_path: &str) -> Result<Option<VideoRecord>> {
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let raw = conn
            .query_row(
                "SELECT record_json FROM videos WHERE file_path=?1",
                [file_path],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if let Some(raw) = raw {
            return Ok(Some(serde_json::from_str(&raw)?));
        }
        let target = storage::normalized_path(Path::new(file_path));
        Ok(all_videos(conn)?
            .into_iter()
            .find(|r| storage::normalized_path(Path::new(&r.file_path)) == target))
    }
    /// Backward compatible search + single-tag API.
    pub fn list_videos(&self, query: Option<&str>, tag: Option<&str>) -> Result<Vec<VideoRecord>> {
        self.list_videos_filtered(&VideoListFilter {
            query: query.map(str::to_owned),
            tags: tag.into_iter().map(str::to_owned).collect(),
            ..Default::default()
        })
    }
    pub fn list_videos_filtered(&self, filter: &VideoListFilter) -> Result<Vec<VideoRecord>> {
        let inner = self.lock()?;
        filter_videos_conn(inner.conn()?, filter)
    }
    pub fn delete_video(&self, id: &str, delete_artifacts: bool) -> Result<()> {
        if delete_artifacts {
            let (root, record, others) = {
                let inner = self.lock()?;
                let conn = inner.conn()?;
                (
                    inner.data_dir().to_path_buf(),
                    get_video_conn(conn, id)?,
                    all_videos(conn)?,
                )
            };
            // Slow filesystem cleanup must not hold the connection lock used by other videos.
            if let Some(record) = record {
                storage::remove_video_artifacts(&root, &record, &others)?;
            }
        }
        let mut inner = self.lock()?;
        inner
            .conn()?
            .execute("DELETE FROM videos WHERE id=?1", [id])?;
        inner.deleted_video_ids.insert(id.into());
        Ok(())
    }
    pub fn move_videos_to_project(&self, ids: &[String], project_id: &str) -> Result<()> {
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        require_project(&tx, project_id)?;
        for id in ids {
            let mut r = require_video(&tx, id)?;
            r.project_id = project_id.into();
            r.updated_at = now();
            upsert_video_conn(&tx, &r)?;
            tx.execute(
                "UPDATE task_queue SET project_id=?1,updated_at=?3 WHERE video_id=?2",
                params![project_id, id, now()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn toggle_video_star(&self, id: &str, starred: bool) -> Result<VideoRecord> {
        self.edit_video(id, |r| {
            r.starred = starred;
            Ok(())
        })
    }
    pub fn update_video_summary(
        &self,
        id: &str,
        title: &str,
        summary: &str,
    ) -> Result<VideoRecord> {
        self.edit_video(id, |r| {
            let ov = r.overview.as_mut().context("请先完成总览分析")?;
            ov.title = title.trim().into();
            if let Some(en) = r.enriched.as_mut() {
                en.enriched_summary = summary.into();
            } else {
                ov.overall_summary = summary.into();
            }
            Ok(())
        })
    }
    pub fn update_detail_segments(
        &self,
        id: &str,
        segments: &[DetailSegment],
    ) -> Result<VideoRecord> {
        self.edit_video(id, |r| {
            let mut seen = BTreeSet::new();
            for s in segments {
                ensure!(
                    !s.id.trim().is_empty() && seen.insert(s.id.clone()),
                    "片段 ID 为空或重复"
                );
                ensure!(
                    s.start_sec.is_finite()
                        && s.end_sec.is_finite()
                        && s.start_sec >= 0.0
                        && s.end_sec > s.start_sec,
                    "片段时间范围无效"
                );
                if let Some(m) = &r.meta {
                    ensure!(s.end_sec <= m.duration, "片段超出视频时长");
                }
            }
            r.overview
                .as_mut()
                .context("请先完成总览分析")?
                .detail_segments = segments.to_vec();
            Ok(())
        })
    }
    fn edit_video<F>(&self, id: &str, edit: F) -> Result<VideoRecord>
    where
        F: FnOnce(&mut VideoRecord) -> Result<()>,
    {
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut r = require_video(&tx, id)?;
        edit(&mut r)?;
        r.updated_at = now();
        upsert_video_conn(&tx, &r)?;
        tx.commit()?;
        Ok(r)
    }

    pub fn get_project(&self, id: &str) -> Result<Option<ProjectRecord>> {
        let inner = self.lock()?;
        get_project_conn(inner.conn()?, id)
    }
    pub fn list_projects(&self) -> Result<Vec<ProjectSummary>> {
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let videos = all_videos(conn)?;
        let mut stmt = conn.prepare("SELECT id FROM projects ORDER BY created_at, id")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for id in ids {
            let project = require_project(conn, &id)?;
            let mut s = ProjectSummary {
                project,
                video_count: 0,
                completed_count: 0,
                total_duration_sec: 0.0,
                total_tokens: 0,
                estimated_cost_rmb: 0.0,
            };
            for r in videos.iter().filter(|r| r.project_id == id) {
                s.video_count += 1;
                s.completed_count += usize::from(r.status == "completed");
                s.total_duration_sec += r.meta.as_ref().map(|m| m.duration).unwrap_or(0.0);
                let (tokens, cost) = video_usage(r);
                s.total_tokens += tokens;
                s.estimated_cost_rmb += cost;
            }
            out.push(s);
        }
        Ok(out)
    }
    pub fn upsert_project(&self, input: &ProjectInput) -> Result<ProjectRecord> {
        ensure!(!input.name.trim().is_empty(), "项目名称不能为空");
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let id = input
            .id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        ensure!(
            preset_exists(conn, &input.default_preset_id)?,
            "提示词预设不存在"
        );
        let created = get_project_conn(conn, &id)?
            .map(|p| p.created_at)
            .unwrap_or_else(now);
        let project = ProjectRecord {
            id,
            name: input.name.trim().into(),
            description: input.description.clone(),
            color: input.color.clone(),
            default_preset_id: input.default_preset_id.clone(),
            linked_folders: unique_strings(&input.linked_folders),
            created_at: created,
            updated_at: now(),
        };
        write_project(conn, &project)?;
        Ok(project)
    }
    pub fn delete_project(&self, id: &str, move_videos_to: Option<&str>) -> Result<()> {
        ensure!(id != "default", "未分类项目不可删除");
        let target = move_videos_to.unwrap_or("default");
        ensure!(target != id, "不能移动到正在删除的项目");
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        require_project(&tx, id)?;
        require_project(&tx, target)?;
        for mut r in all_videos(&tx)?.into_iter().filter(|r| r.project_id == id) {
            r.project_id = target.into();
            r.updated_at = now();
            upsert_video_conn(&tx, &r)?;
        }
        tx.execute(
            "UPDATE task_queue SET project_id=?1,updated_at=?3 WHERE project_id=?2",
            params![target, id, now()],
        )?;
        tx.execute("DELETE FROM projects WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// No media decoding is required to import. Metadata can be filled by the pipeline later.
    pub fn import_videos(
        &self,
        paths: &[String],
        project_id: &str,
        recursive: bool,
    ) -> Result<ImportResult> {
        let mut files = BTreeMap::<String, PathBuf>::new();
        let mut folders = Vec::new();
        for p in paths {
            let p = Path::new(p);
            ensure!(p.exists(), "导入路径不存在：{}", p.display());
            if p.is_file() && is_video_file(p) {
                let path = fs::canonicalize(p)?;
                files.insert(storage::normalized_path(&path), path);
            } else if p.is_dir() {
                folders.push(storage::display_path(&fs::canonicalize(p)?));
                let walk = WalkDir::new(p).follow_links(false).max_depth(if recursive {
                    usize::MAX
                } else {
                    1
                });
                for e in walk {
                    let e = e?;
                    if e.file_type().is_file() && is_video_file(e.path()) {
                        let path = fs::canonicalize(e.path())?;
                        files.insert(storage::normalized_path(&path), path);
                    }
                }
            }
        }
        // Hash before acquiring the database lock; no partial import if a source is unreadable.
        let files = files
            .into_values()
            .map(|p| compute_edge_hash(&p).map(|h| (p, h)))
            .collect::<Result<Vec<_>>>()?;
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut project = require_project(&tx, project_id)?;
        let settings = read_settings(&tx)?;
        let mut existing = all_videos(&tx)?;
        let mut result = ImportResult::default();
        for (path, hash) in files {
            let path_str = storage::display_path(&path);
            // Backfill a pre-v1 fingerprint on first encounter with that source.
            if let Some(r) = existing.iter_mut().find(|r| {
                storage::normalized_path(Path::new(&r.file_path)) == storage::normalized_path(&path)
            }) {
                if r.edge_hash.is_empty() {
                    r.edge_hash = hash;
                    upsert_video_conn(&tx, r)?;
                }
                result.skipped_duplicates.push(r.clone());
                continue;
            }
            // Legacy records without a hash may still refer to an existing copy of the same file.
            for r in existing.iter_mut().filter(|r| r.edge_hash.is_empty()) {
                if let Ok(old_hash) = compute_edge_hash(Path::new(&r.file_path)) {
                    r.edge_hash = old_hash;
                    upsert_video_conn(&tx, r)?;
                }
            }
            if let Some(r) = existing.iter_mut().find(|r| r.edge_hash == hash) {
                if Path::new(&r.file_path).is_file() {
                    result.skipped_duplicates.push(r.clone());
                } else {
                    r.file_path = path_str;
                    r.filename = file_name(&path);
                    r.source_folder = storage::display_path(path.parent().unwrap());
                    r.updated_at = now();
                    upsert_video_conn(&tx, r)?;
                    result.relocated.push(r.clone());
                }
                continue;
            }
            let id = Uuid::new_v4().to_string();
            let video_leaf = format!(
                "{}_{}",
                slug(
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .as_ref()
                ),
                &id[..8]
            );
            let output = if settings.storage.storage_layout == "flat" {
                inner.data_dir().join("workspace").join(video_leaf)
            } else {
                inner
                    .data_dir()
                    .join("projects")
                    .join(format!(
                        "{}_{}",
                        slug(&project.name),
                        slug(&project.id.chars().take(8).collect::<String>())
                    ))
                    .join(video_leaf)
            };
            let created = now();
            let r = VideoRecord {
                project_id: project_id.into(),
                source_folder: storage::display_path(path.parent().unwrap()),
                edge_hash: hash,
                cover_path: String::new(),
                starred: false,
                manual_tags: Vec::new(),
                exported_clips: Vec::new(),
                id,
                file_path: path_str,
                filename: file_name(&path),
                output_dir: storage::display_path(&output),
                status: "idle".into(),
                error_message: None,
                meta: None,
                extraction: None,
                overview: None,
                detail_results: Vec::new(),
                enriched: None,
                created_at: created.clone(),
                updated_at: created,
            };
            upsert_video_conn(&tx, &r)?;
            existing.push(r.clone());
            result.imported.push(r);
        }
        if !folders.is_empty() {
            project.linked_folders.extend(folders);
            project.linked_folders = unique_strings(&project.linked_folders);
            project.updated_at = now();
            write_project(&tx, &project)?;
        }
        tx.commit()?;
        Ok(result)
    }
    pub fn sync_project_folders(&self, project_id: &str) -> Result<ImportResult> {
        let p = self.get_project(project_id)?.context("项目不存在")?;
        self.import_videos(&p.linked_folders, project_id, true)
    }

    pub fn list_providers(&self) -> Result<Vec<ProviderConfig>> {
        let inner = self.lock()?;
        providers_conn(inner.conn()?)
    }
    pub fn upsert_provider(&self, provider: &ProviderConfig) -> Result<ProviderConfig> {
        let mut p = provider.clone();
        if p.id.trim().is_empty() {
            p.id = Uuid::new_v4().to_string();
        }
        ensure!(!p.name.trim().is_empty(), "供应商名称不能为空");
        let url = reqwest::Url::parse(p.base_url.trim()).context("供应商 URL 无效")?;
        ensure!(
            matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
            "供应商 URL 须使用 http 或 https"
        );
        ensure!(
            p.timeout_sec > 0 && p.timeout_sec <= i64::MAX as u64,
            "请求超时无效"
        );
        ensure!(
            p.price_per_million_rmb.is_finite() && p.price_per_million_rmb >= 0.0,
            "供应商价格无效"
        );
        ensure!(
            p.last_latency_ms.is_none_or(|n| n <= i64::MAX as u64),
            "延迟值无效"
        );
        p.base_url = p.base_url.trim().trim_end_matches('/').into();
        p.models = unique_strings(&p.models);
        let inner = self.lock()?;
        let conn = inner.conn()?;
        write_provider(conn, &p)?;
        Ok(p)
    }
    /// Reject deletion while referenced, making routing failures explicit instead of changing vendors.
    pub fn delete_provider(&self, id: &str) -> Result<()> {
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let s = read_settings(conn)?;
        ensure!(
            !routing_routes(&s.model_routing)
                .iter()
                .any(|r| r.provider_id == id),
            "供应商仍被阶段路由引用，请先更改模型分配"
        );
        conn.execute("DELETE FROM providers WHERE id=?1", [id])?;
        Ok(())
    }
    pub fn resolve_route(&self, route: &StageModelRoute) -> Result<ResolvedModelRoute> {
        let inner = self.lock()?;
        resolve_route_conn(inner.conn()?, route)
    }
    pub fn resolve_stage_route(&self, stage: &str) -> Result<ResolvedModelRoute> {
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let s = read_settings(conn)?;
        let route = match stage {
            "overview" => &s.model_routing.overview,
            "detail" => &s.model_routing.detail,
            "merge" | "enrich" => {
                ensure!(s.model_routing.use_llm_merge, "融合阶段已选择结构化直拼");
                &s.model_routing.merge
            }
            "ask" => &s.model_routing.ask,
            _ => bail!("未知模型阶段：{stage}"),
        };
        resolve_route_conn(conn, route)
    }

    pub fn list_tags_summary(
        &self,
        project_id: Option<&str>,
        folder: Option<&str>,
    ) -> Result<Vec<TagStat>> {
        let records = self.list_videos_filtered(&VideoListFilter {
            project_id: project_id.map(str::to_owned),
            folder: folder.map(str::to_owned),
            ..Default::default()
        })?;
        let mut stats = BTreeMap::<String, TagStat>::new();
        for r in records {
            for tag in collect_all_tags(&r) {
                let stat = stats
                    .entry(tag.to_lowercase())
                    .or_insert(TagStat { tag, count: 0 });
                stat.count += 1;
            }
        }
        let mut out: Vec<_> = stats.into_values().collect();
        out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
        Ok(out)
    }
    pub fn filter_videos_by_tags(
        &self,
        tags: &[String],
        match_mode: &str,
        project_id: Option<&str>,
        folder: Option<&str>,
    ) -> Result<Vec<VideoRecord>> {
        self.list_videos_filtered(&VideoListFilter {
            tagged_only: true,
            tags: tags.to_vec(),
            match_mode: match_mode.into(),
            project_id: project_id.map(str::to_owned),
            folder: folder.map(str::to_owned),
            ..Default::default()
        })
    }
    /// `tags` is the complete edited set; removed AI tags must not reappear from another stage.
    pub fn update_video_tags(&self, id: &str, tags: &[String]) -> Result<VideoRecord> {
        self.edit_video(id, |r| {
            r.manual_tags = unique_strings(tags);
            if let Some(o) = &mut r.overview {
                o.tags.clear();
            }
            if let Some(e) = &mut r.enriched {
                e.merged_tags.clear();
            }
            for d in &mut r.detail_results {
                d.extra_tags.clear();
            }
            Ok(())
        })
    }
    pub fn merge_tags(&self, sources: &[String], target: &str) -> Result<usize> {
        ensure!(!target.trim().is_empty(), "目标标签不能为空");
        self.transform_tags(sources, Some(target.trim()))
    }
    pub fn rename_tag(&self, old: &str, target: &str) -> Result<usize> {
        self.merge_tags(&[old.into()], target)
    }
    pub fn delete_tag(&self, tag: &str) -> Result<usize> {
        self.transform_tags(&[tag.into()], None)
    }
    fn transform_tags(&self, sources: &[String], target: Option<&str>) -> Result<usize> {
        let sources: BTreeSet<_> = unique_strings(sources)
            .iter()
            .map(|s| s.to_lowercase())
            .collect();
        ensure!(!sources.is_empty(), "源标签不能为空");
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut count = 0;
        for mut r in all_videos(&tx)? {
            if !collect_all_tags(&r)
                .iter()
                .any(|t| sources.contains(&t.to_lowercase()))
            {
                continue;
            }
            let change = |tags: &mut Vec<String>| {
                *tags = unique_strings(
                    &tags
                        .iter()
                        .filter_map(|t| {
                            if sources.contains(&t.trim().to_lowercase()) {
                                target.map(str::to_owned)
                            } else {
                                Some(t.clone())
                            }
                        })
                        .collect::<Vec<_>>(),
                );
            };
            change(&mut r.manual_tags);
            if let Some(o) = &mut r.overview {
                change(&mut o.tags);
            }
            if let Some(e) = &mut r.enriched {
                change(&mut e.merged_tags);
            }
            for d in &mut r.detail_results {
                change(&mut d.extra_tags);
            }
            r.updated_at = now();
            upsert_video_conn(&tx, &r)?;
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }
    pub fn global_search(&self, query: &str, scope: &str) -> Result<GlobalSearchResult> {
        let q = query.trim().to_lowercase();
        let scope = scope.to_ascii_lowercase();
        ensure!(
            matches!(
                scope.as_str(),
                "all" | "videos" | "video" | "ocr" | "moments" | "moment"
            ),
            "未知搜索范围"
        );
        let mut out = GlobalSearchResult::default();
        if q.is_empty() {
            return Ok(out);
        }
        let records = self.list_videos(Some(query), None)?;
        for r in records {
            let title = video_title(&r);
            if matches!(scope.as_str(), "all" | "videos" | "video") {
                out.videos.push(r.clone());
            }
            if matches!(scope.as_str(), "all" | "ocr") {
                for d in &r.detail_results {
                    for text in &d.visible_text {
                        if text.to_lowercase().contains(&q) {
                            out.ocr_hits.push(OcrSearchHit {
                                video_id: r.id.clone(),
                                video_title: title.clone(),
                                project_id: r.project_id.clone(),
                                timestamp_sec: d.start_sec,
                                text: text.clone(),
                            });
                        }
                    }
                }
            }
            if matches!(scope.as_str(), "all" | "moments" | "moment") {
                let mut push = |start, end, kind: &str, heading: &str, text: String| {
                    if format!("{heading}\n{text}").to_lowercase().contains(&q) {
                        out.moment_hits.push(MomentSearchHit {
                            video_id: r.id.clone(),
                            video_title: title.clone(),
                            project_id: r.project_id.clone(),
                            start_sec: start,
                            end_sec: end,
                            kind: kind.into(),
                            title: heading.into(),
                            snippet: text,
                        });
                    }
                };
                if let Some(o) = &r.overview {
                    for e in &o.timeline {
                        push(
                            e.start_sec,
                            e.end_sec,
                            "timeline",
                            "时间线",
                            e.summary.clone(),
                        );
                    }
                    for h in &o.highlights {
                        push(
                            h.start_sec,
                            h.end_sec,
                            "highlight",
                            &h.title,
                            h.reason.clone(),
                        );
                    }
                }
                for d in &r.detail_results {
                    let mut parts = vec![d.detailed_description.clone()];
                    parts.extend(d.key_details.clone());
                    parts.extend(d.visible_text.clone());
                    parts.extend(d.objects_and_subjects.clone());
                    push(d.start_sec, d.end_sec, "detail", &d.label, parts.join("\n"));
                }
            }
        }
        Ok(out)
    }

    pub fn enqueue_tasks(&self, ids: &[String], kind: &str) -> Result<Vec<QueueTask>> {
        ensure!(
            matches!(kind, "full" | "extract" | "overview" | "detail"),
            "未知任务类型"
        );
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut tasks = queue_tasks_conn(&tx)?;
        let mut position = tasks.iter().map(|t| t.position).max().unwrap_or(-1);
        let mut out = Vec::new();
        for id in unique_strings(ids) {
            let r = require_video(&tx, &id)?;
            if let Some(existing) = tasks.iter().find(|t| {
                t.video_id == id
                    && t.task_kind == kind
                    && matches!(t.status.as_str(), "queued" | "running" | "paused")
            }) {
                out.push(existing.clone());
                continue;
            }
            position = position.checked_add(1).context("队列位置超出范围")?;
            let ts = now();
            let t = QueueTask {
                id: Uuid::new_v4().to_string(),
                video_id: id,
                project_id: r.project_id,
                task_kind: kind.into(),
                status: "queued".into(),
                current_stage: "idle".into(),
                progress: 0.0,
                position,
                retry_count: 0,
                error_message: None,
                last_status_note: None,
                error_category: None,
                error_id: None,
                created_at: ts.clone(),
                updated_at: ts,
                trigger_source: manual_trigger_source(),
                ..Default::default()
            };
            write_queue_task(&tx, &t, true)?;
            tasks.push(t.clone());
            out.push(t);
        }
        tx.commit()?;
        Ok(out)
    }
    pub fn list_queue_tasks(&self) -> Result<Vec<QueueTask>> {
        let inner = self.lock()?;
        queue_tasks_conn(inner.conn()?)
    }
    pub fn get_queue_task(&self, id: &str) -> Result<Option<QueueTask>> {
        let inner = self.lock()?;
        queue_task_conn(inner.conn()?, id)
    }
    /// One indexed row, with no queue scan or read/modify/write race against task control.
    pub fn update_task_progress(
        &self,
        id: &str,
        stage: &str,
        progress: f64,
        status_note: Option<&str>,
    ) -> Result<bool> {
        ensure!(
            progress.is_finite() && (0.0..=1.0).contains(&progress),
            "队列进度无效"
        );
        let inner = self.lock()?;
        Ok(inner.conn()?.execute(
            "UPDATE task_queue SET current_stage=?2,progress=?3,last_status_note=?4,updated_at=?5 WHERE id=?1 AND status='running'",
            params![id, stage, progress, status_note, now()],
        )? == 1)
    }
    pub(crate) fn cancel_tasks_for_videos(
        &self,
        video_ids: &[String],
        include_running: bool,
    ) -> Result<usize> {
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut changed = 0;
        for id in video_ids {
            changed += tx.execute(
                "UPDATE task_queue SET status='cancelled',last_status_note=NULL,error_category='cancelled',updated_at=?2 WHERE video_id=?1 AND (status IN ('queued','paused','failed') OR (?3 AND status='running'))",
                params![id, now(), include_running],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }
    pub fn update_queue_task(&self, task: &QueueTask) -> Result<()> {
        validate_task(task)?;
        let inner = self.lock()?;
        let mut t = task.clone();
        t.updated_at = now();
        write_queue_task(inner.conn()?, &t, false)
    }
    pub fn recover_queue(&self) -> Result<usize> {
        let inner = self.lock()?;
        recover_queue_conn(inner.conn()?)
    }
    pub fn reorder_queue_task(&self, id: &str, direction: &str) -> Result<Vec<QueueTask>> {
        ensure!(matches!(direction, "up" | "down" | "top"), "未知调序方向");
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let all = queue_tasks_conn(&tx)?;
        let t = all.iter().find(|t| t.id == id).context("队列任务不存在")?;
        ensure!(t.status == "queued", "仅排队中的任务可调序");
        let mut queued: Vec<_> = all.into_iter().filter(|t| t.status == "queued").collect();
        let slots: Vec<_> = queued.iter().map(|t| t.position).collect();
        let at = queued.iter().position(|t| t.id == id).unwrap();
        match direction {
            "up" if at > 0 => queued.swap(at, at - 1),
            "down" if at + 1 < queued.len() => queued.swap(at, at + 1),
            "top" => {
                let t = queued.remove(at);
                queued.insert(0, t);
            }
            _ => {}
        }
        // Rewrite ordered, distinct positions even if an older database contained ties.
        let mut previous = i64::MIN;
        for (mut t, slot) in queued.into_iter().zip(slots) {
            let pos = if slot <= previous {
                previous.checked_add(1).context("队列位置超出范围")?
            } else {
                slot
            };
            previous = pos;
            t.position = pos;
            t.updated_at = now();
            write_queue_task(&tx, &t, false)?;
        }
        let result = queue_tasks_conn(&tx)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn set_queue_task_status(&self, id: &str, status: &str) -> Result<QueueTask> {
        ensure!(
            matches!(
                status,
                "queued" | "running" | "paused" | "completed" | "failed" | "cancelled"
            ),
            "未知队列状态"
        );
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let mut t = queue_task_conn(conn, id)?.context("队列任务不存在")?;
        t.status = status.into();
        t.updated_at = now();
        if status == "completed" {
            t.progress = 1.0;
        }
        write_queue_task(conn, &t, false)?;
        Ok(t)
    }
    pub fn retry_queue_task(&self, id: &str) -> Result<QueueTask> {
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let mut t = queue_task_conn(conn, id)?.context("队列任务不存在")?;
        ensure!(
            matches!(t.status.as_str(), "failed" | "paused" | "cancelled"),
            "该任务无需重试"
        );
        let r = require_video(conn, &t.video_id)?;
        // Preserve paid results. The executor verifies artifact existence before deciding to reuse.
        t.current_stage = if r.overview.is_some() {
            "detail"
        } else if r.extraction.is_some() {
            "overview"
        } else {
            "extract"
        }
        .into();
        t.retry_count = t.retry_count.checked_add(1).context("重试次数超出范围")?;
        t.status = "queued".into();
        t.error_message = None;
        t.last_status_note = None;
        t.error_category = None;
        t.error_id = None;
        t.updated_at = now();
        write_queue_task(conn, &t, false)?;
        Ok(t)
    }
    pub fn clear_completed_tasks(&self) -> Result<usize> {
        let inner = self.lock()?;
        Ok(inner.conn()?.execute(
            "DELETE FROM task_queue WHERE status IN ('completed','cancelled')",
            [],
        )?)
    }

    pub fn list_video_chats(&self, video_id: &str) -> Result<Vec<ChatMessage>> {
        let inner = self.lock()?;
        let mut stmt = inner.conn()?.prepare("SELECT id,video_id,role,content,reasoning_content,citations_json,created_at FROM video_chats WHERE video_id=?1 ORDER BY created_at,rowid")?;
        let rows = stmt
            .query_map([video_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(id, video_id, role, content, reasoning_content, citations, created_at)| {
                Ok(ChatMessage {
                    id,
                    video_id,
                    role,
                    content,
                    reasoning_content,
                    citations: serde_json::from_str(&citations)?,
                    created_at,
                })
            })
            .collect()
    }
    pub fn save_chat_message(&self, message: &ChatMessage) -> Result<()> {
        ensure!(
            !message.id.is_empty() && matches!(message.role.as_str(), "user" | "assistant"),
            "对话消息 ID 或角色无效"
        );
        ensure!(
            message
                .citations
                .iter()
                .all(|c| c.sec.is_finite() && c.sec >= 0.0),
            "引用时间无效"
        );
        let inner = self.lock()?;
        inner.conn()?.execute("INSERT INTO video_chats(id,video_id,role,content,reasoning_content,citations_json,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(id) DO UPDATE SET content=excluded.content,reasoning_content=excluded.reasoning_content,citations_json=excluded.citations_json WHERE video_chats.video_id=excluded.video_id AND video_chats.role=excluded.role", params![message.id,message.video_id,message.role,message.content,message.reasoning_content,serde_json::to_string(&message.citations)?,message.created_at])?;
        Ok(())
    }
    pub fn clear_video_chats(&self, video_id: &str) -> Result<()> {
        let inner = self.lock()?;
        inner
            .conn()?
            .execute("DELETE FROM video_chats WHERE video_id=?1", [video_id])?;
        Ok(())
    }
    pub fn get_prompt_presets(&self) -> Result<Vec<PromptPreset>> {
        let inner = self.lock()?;
        presets_conn(inner.conn()?)
    }
    pub fn save_custom_preset(&self, preset: &PromptPreset) -> Result<Vec<PromptPreset>> {
        ensure!(
            !preset.id.trim().is_empty() && !preset.name.trim().is_empty(),
            "预设 ID 与名称不能为空"
        );
        ensure!(
            !default_prompt_presets().iter().any(|p| p.id == preset.id),
            "内置预设不可覆盖，请复制为新预设"
        );
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let mut s = read_settings(conn)?;
        s.custom_presets.retain(|p| p.id != preset.id);
        s.custom_presets.push(preset.clone());
        write_settings(conn, &s)?;
        presets_conn(conn)
    }
    pub fn delete_custom_preset(&self, id: &str) -> Result<Vec<PromptPreset>> {
        ensure!(
            !default_prompt_presets().iter().any(|p| p.id == id),
            "内置预设不可删除"
        );
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut s = read_settings(&tx)?;
        s.custom_presets.retain(|p| p.id != id);
        if s.prompts.active_preset_id == id {
            s.prompts = PromptConfig::default();
        }
        write_settings(&tx, &s)?;
        tx.execute("UPDATE projects SET default_preset_id='general',updated_at=?1 WHERE default_preset_id=?2", params![now(),id])?;
        let result = presets_conn(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

fn open_connection(path: &Path) -> Result<Connection> {
    let mut conn =
        Connection::open(path).with_context(|| format!("无法打开数据库：{}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
    )?;
    let tx = conn.transaction()?;
    tx.execute_batch(r#"
        CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS videos(id TEXT PRIMARY KEY,file_path TEXT UNIQUE NOT NULL,filename TEXT NOT NULL,status TEXT NOT NULL DEFAULT 'idle',record_json TEXT NOT NULL,search_text TEXT NOT NULL DEFAULT '',updated_at TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS projects(id TEXT PRIMARY KEY,name TEXT NOT NULL,description TEXT NOT NULL DEFAULT '',color TEXT NOT NULL DEFAULT '#38bdf8',default_preset_id TEXT NOT NULL DEFAULT 'general',linked_folders_json TEXT NOT NULL DEFAULT '[]',created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS providers(id TEXT PRIMARY KEY,name TEXT NOT NULL,base_url TEXT NOT NULL,api_key TEXT NOT NULL DEFAULT '',models_json TEXT NOT NULL DEFAULT '[]',price_per_million_rmb REAL NOT NULL DEFAULT 0.0,timeout_sec INTEGER NOT NULL DEFAULT 180,enabled INTEGER NOT NULL DEFAULT 1,last_latency_ms INTEGER,headers_json TEXT NOT NULL DEFAULT '{}',created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS video_tags(video_id TEXT NOT NULL,tag TEXT NOT NULL,source TEXT NOT NULL DEFAULT 'ai',PRIMARY KEY(video_id,tag),FOREIGN KEY(video_id) REFERENCES videos(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS task_queue(id TEXT PRIMARY KEY,video_id TEXT NOT NULL,project_id TEXT NOT NULL DEFAULT 'default',task_kind TEXT NOT NULL DEFAULT 'full',status TEXT NOT NULL DEFAULT 'queued',current_stage TEXT NOT NULL DEFAULT 'idle',progress REAL NOT NULL DEFAULT 0.0,position INTEGER NOT NULL DEFAULT 0,retry_count INTEGER NOT NULL DEFAULT 0,error_message TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,FOREIGN KEY(video_id) REFERENCES videos(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS video_chats(id TEXT PRIMARY KEY,video_id TEXT NOT NULL,role TEXT NOT NULL,content TEXT NOT NULL,citations_json TEXT NOT NULL DEFAULT '[]',created_at TEXT NOT NULL,FOREIGN KEY(video_id) REFERENCES videos(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS error_logs (
            id TEXT PRIMARY KEY,
            occurred_at TEXT NOT NULL,
            category TEXT NOT NULL,
            severity TEXT NOT NULL DEFAULT 'error',
            stage TEXT NOT NULL DEFAULT '',
            video_id TEXT,
            video_name TEXT,
            task_id TEXT,
            provider_name TEXT,
            model_name TEXT,
            http_status INTEGER,
            summary TEXT NOT NULL,
            raw_error TEXT NOT NULL,
            suggested_fix TEXT NOT NULL DEFAULT '',
            action_target TEXT NOT NULL DEFAULT '',
            context_json TEXT NOT NULL DEFAULT '{}'
        );
        CREATE INDEX IF NOT EXISTS idx_error_logs_time ON error_logs(occurred_at DESC);
        CREATE INDEX IF NOT EXISTS idx_error_logs_category ON error_logs(category);
    "#)?;
    for (column, ddl) in [
        ("project_id", "TEXT NOT NULL DEFAULT 'default'"),
        ("source_folder", "TEXT NOT NULL DEFAULT ''"),
        ("edge_hash", "TEXT NOT NULL DEFAULT ''"),
        ("cover_path", "TEXT NOT NULL DEFAULT ''"),
        ("starred", "INTEGER NOT NULL DEFAULT 0"),
        ("ocr_text", "TEXT NOT NULL DEFAULT ''"),
        ("total_tokens", "INTEGER NOT NULL DEFAULT 0"),
        ("estimated_cost_rmb", "REAL NOT NULL DEFAULT 0.0"),
        ("created_at", "TEXT NOT NULL DEFAULT ''"),
    ] {
        add_column(&tx, "videos", column, ddl)?;
    }
    for column in ["last_status_note", "error_category", "error_id"] {
        add_column(&tx, "task_queue", column, "TEXT")?;
    }
    for (column, ddl) in [
        ("trigger_source", "TEXT NOT NULL DEFAULT 'manual'"),
        ("routing_override_json", "TEXT"),
        ("override_vlm_workers", "INTEGER"),
        ("tokens_used", "INTEGER NOT NULL DEFAULT 0"),
        ("estimated_cost_rmb", "REAL NOT NULL DEFAULT 0.0"),
        ("completion_recorded", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        add_column(&tx, "task_queue", column, ddl)?;
    }
    tx.execute_batch(r#"
        CREATE TABLE IF NOT EXISTS schedule_rules (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
            start_time TEXT NOT NULL, end_time TEXT NOT NULL, days_of_week_json TEXT NOT NULL,
            scope_kind TEXT NOT NULL DEFAULT 'all', scope_value TEXT NOT NULL DEFAULT '',
            sort_order TEXT NOT NULL DEFAULT 'shortest_first', include_failed INTEGER NOT NULL DEFAULT 1,
            override_model_enabled INTEGER NOT NULL DEFAULT 0, override_routing_json TEXT NOT NULL DEFAULT '{}',
            override_vlm_workers INTEGER, max_videos_per_run INTEGER NOT NULL DEFAULT 0,
            max_tokens_per_run INTEGER NOT NULL DEFAULT 0, max_cost_rmb_per_run REAL NOT NULL DEFAULT 0.0,
            consecutive_fail_limit INTEGER NOT NULL DEFAULT 3, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
            record_json TEXT NOT NULL
        );
        -- Deliberately retain run history when a rule is deleted; tasks must never cascade away.
        CREATE TABLE IF NOT EXISTS schedule_runs (
            id TEXT PRIMARY KEY, rule_id TEXT NOT NULL, rule_name TEXT NOT NULL,
            started_at TEXT NOT NULL, ended_at TEXT, status TEXT NOT NULL,
            videos_queued INTEGER NOT NULL DEFAULT 0, videos_completed INTEGER NOT NULL DEFAULT 0,
            videos_failed INTEGER NOT NULL DEFAULT 0, tokens_used INTEGER NOT NULL DEFAULT 0,
            estimated_cost_rmb REAL NOT NULL DEFAULT 0.0, stop_reason TEXT NOT NULL DEFAULT '',
            consecutive_fails INTEGER NOT NULL DEFAULT 0, window_key TEXT, window_ends_at TEXT,
            manual_trigger INTEGER NOT NULL DEFAULT 0, rule_snapshot_json TEXT NOT NULL,
            record_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_schedule_runs_time ON schedule_runs(started_at DESC);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_schedule_window ON schedule_runs(rule_id,window_key)
            WHERE manual_trigger=0 AND window_key IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_queue_trigger ON task_queue(trigger_source,status);
    "#)?;
    add_column(
        &tx,
        "providers",
        "headers_json",
        "TEXT NOT NULL DEFAULT '{}'",
    )?;
    tx.execute_batch(
        r#"
        CREATE INDEX IF NOT EXISTS idx_videos_project ON videos(project_id);
        CREATE INDEX IF NOT EXISTS idx_videos_folder ON videos(source_folder);
        CREATE INDEX IF NOT EXISTS idx_videos_edge_hash ON videos(edge_hash);
        CREATE INDEX IF NOT EXISTS idx_videos_updated ON videos(updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_video_tags_tag ON video_tags(tag);
        CREATE INDEX IF NOT EXISTS idx_queue_pos ON task_queue(position ASC);
        CREATE INDEX IF NOT EXISTS idx_queue_video ON task_queue(video_id);
        CREATE INDEX IF NOT EXISTS idx_chats_video ON video_chats(video_id,created_at ASC);
    "#,
    )?;
    if get_project_conn(&tx, "default")?.is_none() {
        let ts = now();
        write_project(
            &tx,
            &ProjectRecord {
                id: "default".into(),
                name: "未分类".into(),
                description: String::new(),
                color: "#38bdf8".into(),
                default_preset_id: "general".into(),
                linked_folders: Vec::new(),
                created_at: ts.clone(),
                updated_at: ts,
            },
        )?;
    }
    let version: Option<String> = tx
        .query_row(
            "SELECT value FROM settings WHERE key='data_schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if version.as_deref() != Some("1") {
        // Every legacy JSON is decoded before commit. Bad records abort the migration without loss.
        for mut r in all_videos(&tx)? {
            if r.project_id.trim().is_empty() {
                r.project_id = default_project_id();
            }
            if get_project_conn(&tx, &r.project_id)?.is_none() {
                r.project_id = default_project_id();
            }
            if r.source_folder.is_empty() {
                r.source_folder = Path::new(&r.file_path)
                    .parent()
                    .map(storage::display_path)
                    .unwrap_or_default();
            }
            upsert_video_conn(&tx, &r)?;
        }
        migrate_legacy_settings(&tx)?;
        tx.execute("INSERT INTO settings(key,value) VALUES('data_schema_version','1') ON CONFLICT(key) DO UPDATE SET value='1'", [])?;
    }
    tx.commit()?;
    add_column(
        &conn,
        "video_chats",
        "reasoning_content",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    Ok(conn)
}
fn add_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !names.iter().any(|n| n == column) {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ddl};"))?;
    }
    Ok(())
}
fn apply_location(s: &mut AppSettings, root: &Path) {
    s.storage.data_dir = storage::display_path(root);
    if s.workspace_dir.trim().is_empty() {
        s.workspace_dir = storage::display_path(&root.join("projects"));
    }
}
fn read_settings(conn: &Connection) -> Result<AppSettings> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key='app_settings'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| serde_json::from_str(&s).context("设置 JSON 无效"))
        .unwrap_or_else(|| Ok(AppSettings::default()))
}
fn write_settings(conn: &Connection, s: &AppSettings) -> Result<()> {
    conn.execute("INSERT INTO settings(key,value) VALUES('app_settings',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [serde_json::to_string(s)?])?;
    Ok(())
}
fn migrate_legacy_settings(conn: &Connection) -> Result<()> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key='app_settings'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let mut s = read_settings(conn)?;
    let legacy = raw
        .as_ref()
        .map(|r| serde_json::from_str::<serde_json::Value>(r))
        .transpose()?
        .is_some_and(|v| v.get("modelRouting").is_none());
    if providers_conn(conn)?.is_empty() {
        for (id, name, url, models) in [
            (
                "openai",
                "OpenAI",
                "https://api.openai.com/v1",
                vec!["gpt-4o-mini", "gpt-4o"],
            ),
            (
                "bailian",
                "阿里云百炼",
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                vec!["qwen-vl-max", "qwen-vl-plus"],
            ),
            (
                "openrouter",
                "OpenRouter",
                "https://openrouter.ai/api/v1",
                vec!["openai/gpt-4o-mini"],
            ),
            (
                "siliconflow",
                "SiliconFlow",
                "https://api.siliconflow.cn/v1",
                vec!["Qwen/Qwen2.5-VL-72B-Instruct"],
            ),
            (
                "ollama",
                "Ollama 本地",
                "http://localhost:11434/v1",
                vec!["llava"],
            ),
        ] {
            write_provider(
                conn,
                &ProviderConfig {
                    id: id.into(),
                    name: name.into(),
                    base_url: url.into(),
                    models: models.into_iter().map(str::to_owned).collect(),
                    ..Default::default()
                },
            )?;
        }
    }
    if legacy {
        let import_endpoint = |id: &str, e: &ModelEndpoint| -> Result<StageModelRoute> {
            write_provider(
                conn,
                &ProviderConfig {
                    id: id.into(),
                    name: e.provider_name.clone(),
                    base_url: e.base_url.clone(),
                    api_key: e.api_key.clone(),
                    models: vec![e.model.clone()],
                    timeout_sec: e.timeout_sec,
                    ..Default::default()
                },
            )?;
            Ok(StageModelRoute {
                provider_id: id.into(),
                model: e.model.clone(),
                image_detail: e.image_detail.clone(),
                temperature: e.temperature,
                max_tokens: e.max_tokens,
            })
        };
        s.model_routing.overview = import_endpoint("legacy-overview", &s.overview_model)?;
        s.model_routing.detail = if s.use_separate_detail_model {
            import_endpoint("legacy-detail", &s.detail_model)?
        } else {
            s.model_routing.overview.clone()
        };
        s.model_routing.ask = s.model_routing.overview.clone();
        s.model_routing.merge = StageModelRoute {
            image_detail: "text".into(),
            ..s.model_routing.overview.clone()
        };
        s.model_routing.use_llm_merge = s.prompts.use_llm_merge;
        s.concurrency.auto_run_detail_pass = s.auto_run_detail_pass;
    }
    write_settings(conn, &s)
}
fn all_videos(conn: &Connection) -> Result<Vec<VideoRecord>> {
    let mut stmt = conn.prepare("SELECT record_json FROM videos ORDER BY updated_at DESC,id")?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|s| serde_json::from_str(&s).context("视频记录 JSON 无效"))
        .collect()
}
fn get_video_conn(conn: &Connection, id: &str) -> Result<Option<VideoRecord>> {
    let raw: Option<String> = conn
        .query_row("SELECT record_json FROM videos WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    raw.map(|s| serde_json::from_str(&s).context("视频记录 JSON 无效"))
        .transpose()
}
fn require_video(conn: &Connection, id: &str) -> Result<VideoRecord> {
    get_video_conn(conn, id)?.with_context(|| format!("视频不存在：{id}"))
}
fn upsert_video_conn(conn: &Connection, r: &VideoRecord) -> Result<()> {
    ensure!(
        !r.id.trim().is_empty() && !r.file_path.trim().is_empty(),
        "视频 ID 与源路径不能为空"
    );
    require_project(conn, &r.project_id)?;
    let (tokens, cost) = video_usage(r);
    ensure!(
        tokens <= i64::MAX as u64 && cost.is_finite() && cost >= 0.0,
        "Token 或费用统计无效"
    );
    conn.execute(r#"INSERT INTO videos(id,project_id,source_folder,edge_hash,file_path,filename,cover_path,starred,status,record_json,search_text,ocr_text,total_tokens,estimated_cost_rmb,created_at,updated_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
        ON CONFLICT(id) DO UPDATE SET project_id=excluded.project_id,source_folder=excluded.source_folder,edge_hash=excluded.edge_hash,file_path=excluded.file_path,filename=excluded.filename,cover_path=excluded.cover_path,starred=excluded.starred,status=excluded.status,record_json=excluded.record_json,search_text=excluded.search_text,ocr_text=excluded.ocr_text,total_tokens=excluded.total_tokens,estimated_cost_rmb=excluded.estimated_cost_rmb,created_at=excluded.created_at,updated_at=excluded.updated_at"#,
        params![r.id,r.project_id,r.source_folder,r.edge_hash,r.file_path,r.filename,r.cover_path,r.starred,r.status,serde_json::to_string(r)?,build_search_text(r),build_ocr_text(r),tokens as i64,cost,r.created_at,r.updated_at])?;
    conn.execute("DELETE FROM video_tags WHERE video_id=?1", [&r.id])?;
    for tag in collect_all_tags(r) {
        let source = if r
            .manual_tags
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case(&tag))
        {
            "manual"
        } else {
            "ai"
        };
        conn.execute(
            "INSERT INTO video_tags(video_id,tag,source) VALUES(?1,?2,?3)",
            params![r.id, tag, source],
        )?;
    }
    Ok(())
}
fn filter_videos_conn(conn: &Connection, f: &VideoListFilter) -> Result<Vec<VideoRecord>> {
    let tags: BTreeSet<_> = unique_strings(&f.tags)
        .iter()
        .map(|s| s.to_lowercase())
        .collect();
    let mode = f.match_mode.to_ascii_uppercase();
    ensure!(
        mode.is_empty() || matches!(mode.as_str(), "AND" | "OR"),
        "标签匹配逻辑须为 AND 或 OR"
    );
    let q = f.query.as_deref().unwrap_or("").trim().to_lowercase();
    let folder = f
        .folder
        .as_deref()
        .map(|p| storage::normalized_path(Path::new(p)));
    let mut out = Vec::new();
    for r in all_videos(conn)? {
        if f.project_id.as_ref().is_some_and(|id| r.project_id != *id)
            || f.starred.is_some_and(|s| r.starred != s)
            || f.status.as_ref().is_some_and(|s| r.status != *s)
        {
            continue;
        }
        if let Some(folder) = &folder {
            let source = storage::normalized_path(Path::new(&r.source_folder));
            if source != *folder && !source.starts_with(&format!("{folder}/")) {
                continue;
            }
        }
        if !q.is_empty() && !build_search_text(&r).to_lowercase().contains(&q) {
            continue;
        }
        let actual: BTreeSet<_> = collect_all_tags(&r)
            .iter()
            .map(|s| s.to_lowercase())
            .collect();
        if f.tagged_only && actual.is_empty() {
            continue;
        }
        if !tags.is_empty()
            && (if mode == "OR" {
                tags.is_disjoint(&actual)
            } else {
                !tags.is_subset(&actual)
            })
        {
            continue;
        }
        out.push(r);
    }
    match f.sort_by.as_str() {
        "filename" | "name" => out.sort_by(|a, b| {
            a.filename
                .to_lowercase()
                .cmp(&b.filename.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        }),
        "duration" => out.sort_by(|a, b| {
            b.meta
                .as_ref()
                .map(|m| m.duration)
                .unwrap_or_default()
                .total_cmp(&a.meta.as_ref().map(|m| m.duration).unwrap_or_default())
                .then_with(|| a.id.cmp(&b.id))
        }),
        "" | "updated" | "latest" | "updated_at" => {}
        _ => bail!("未知视频排序方式"),
    }
    Ok(out)
}
fn get_project_conn(conn: &Connection, id: &str) -> Result<Option<ProjectRecord>> {
    let raw = conn.query_row("SELECT id,name,description,color,default_preset_id,linked_folders_json,created_at,updated_at FROM projects WHERE id=?1", [id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?))).optional()?;
    raw.map(
        |(id, name, description, color, default_preset_id, folders, created_at, updated_at)| {
            Ok(ProjectRecord {
                id,
                name,
                description,
                color,
                default_preset_id,
                linked_folders: serde_json::from_str(&folders)?,
                created_at,
                updated_at,
            })
        },
    )
    .transpose()
}
fn require_project(conn: &Connection, id: &str) -> Result<ProjectRecord> {
    get_project_conn(conn, id)?.with_context(|| format!("项目不存在：{id}"))
}
fn write_project(conn: &Connection, p: &ProjectRecord) -> Result<()> {
    conn.execute("INSERT INTO projects(id,name,description,color,default_preset_id,linked_folders_json,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(id) DO UPDATE SET name=excluded.name,description=excluded.description,color=excluded.color,default_preset_id=excluded.default_preset_id,linked_folders_json=excluded.linked_folders_json,updated_at=excluded.updated_at", params![p.id,p.name,p.description,p.color,p.default_preset_id,serde_json::to_string(&p.linked_folders)?,p.created_at,p.updated_at])?;
    Ok(())
}
fn providers_conn(conn: &Connection) -> Result<Vec<ProviderConfig>> {
    let mut stmt = conn.prepare("SELECT id,name,base_url,api_key,models_json,price_per_million_rmb,timeout_sec,enabled,last_latency_ms,headers_json FROM providers ORDER BY created_at,id")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                ProviderConfig {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    base_url: r.get(2)?,
                    api_key: r.get(3)?,
                    models: Vec::new(),
                    price_per_million_rmb: r.get(5)?,
                    timeout_sec: r.get(6)?,
                    enabled: r.get(7)?,
                    last_latency_ms: r.get(8)?,
                    headers: Default::default(),
                },
                r.get::<_, String>(4)?,
                r.get::<_, String>(9)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(mut p, models, headers)| {
            p.models = serde_json::from_str(&models)?;
            p.headers = serde_json::from_str(&headers)?;
            Ok(p)
        })
        .collect()
}
fn write_provider(conn: &Connection, p: &ProviderConfig) -> Result<()> {
    let ts = now();
    conn.execute("INSERT INTO providers(id,name,base_url,api_key,models_json,price_per_million_rmb,timeout_sec,enabled,last_latency_ms,headers_json,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11) ON CONFLICT(id) DO UPDATE SET name=excluded.name,base_url=excluded.base_url,api_key=excluded.api_key,models_json=excluded.models_json,price_per_million_rmb=excluded.price_per_million_rmb,timeout_sec=excluded.timeout_sec,enabled=excluded.enabled,last_latency_ms=excluded.last_latency_ms,headers_json=excluded.headers_json,updated_at=excluded.updated_at", params![p.id,p.name,p.base_url,p.api_key,serde_json::to_string(&p.models)?,p.price_per_million_rmb,p.timeout_sec,p.enabled,p.last_latency_ms,serde_json::to_string(&p.headers)?,ts])?;
    Ok(())
}
fn routing_routes(r: &ModelRoutingConfig) -> [&StageModelRoute; 4] {
    [&r.overview, &r.detail, &r.merge, &r.ask]
}
fn resolve_route_conn(conn: &Connection, r: &StageModelRoute) -> Result<ResolvedModelRoute> {
    let p = providers_conn(conn)?
        .into_iter()
        .find(|p| p.id == r.provider_id)
        .context("阶段路由引用的供应商不存在")?;
    ensure!(p.enabled, "阶段路由引用的供应商已禁用");
    ensure!(
        !r.model.trim().is_empty() && p.models.contains(&r.model),
        "模型不在供应商可用清单中"
    );
    ensure!(
        matches!(r.image_detail.as_str(), "high" | "auto" | "low" | "text"),
        "图像清晰度无效"
    );
    ensure!(
        r.temperature.is_finite() && (0.0..=2.0).contains(&r.temperature) && r.max_tokens > 0,
        "模型参数无效"
    );
    let endpoint = ModelEndpoint {
        provider_name: p.name.clone(),
        base_url: p.base_url.clone(),
        api_key: p.api_key.clone(),
        model: r.model.clone(),
        image_detail: r.image_detail.clone(),
        temperature: r.temperature,
        max_tokens: r.max_tokens,
        timeout_sec: p.timeout_sec,
    };
    Ok(ResolvedModelRoute {
        price_per_million_rmb: p.price_per_million_rmb,
        provider: p,
        endpoint,
    })
}
fn presets_conn(conn: &Connection) -> Result<Vec<PromptPreset>> {
    let mut p = default_prompt_presets();
    for custom in read_settings(conn)?.custom_presets {
        if !p.iter().any(|x| x.id == custom.id) {
            p.push(custom);
        }
    }
    Ok(p)
}
fn preset_exists(conn: &Connection, id: &str) -> Result<bool> {
    Ok(presets_conn(conn)?.iter().any(|p| p.id == id))
}
const QUEUE_COLUMNS: &str = "id,video_id,project_id,task_kind,status,current_stage,progress,position,retry_count,error_message,created_at,updated_at,last_status_note,error_category,error_id,trigger_source,routing_override_json,override_vlm_workers,tokens_used,estimated_cost_rmb";
fn queue_task_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<QueueTask> {
    Ok(QueueTask {
        id: r.get(0)?,
        video_id: r.get(1)?,
        project_id: r.get(2)?,
        task_kind: r.get(3)?,
        status: r.get(4)?,
        current_stage: r.get(5)?,
        progress: r.get(6)?,
        position: r.get(7)?,
        retry_count: r.get(8)?,
        error_message: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        last_status_note: r.get(12)?,
        error_category: r.get(13)?,
        error_id: r.get(14)?,
        trigger_source: r.get(15)?,
        routing_override_json: r.get(16)?,
        override_vlm_workers: r.get(17)?,
        tokens_used: r.get(18)?,
        estimated_cost_rmb: r.get(19)?,
    })
}
fn queue_task_conn(conn: &Connection, id: &str) -> Result<Option<QueueTask>> {
    Ok(conn
        .query_row(
            &format!("SELECT {QUEUE_COLUMNS} FROM task_queue WHERE id=?1"),
            [id],
            queue_task_row,
        )
        .optional()?)
}
fn queue_tasks_conn(conn: &Connection) -> Result<Vec<QueueTask>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {QUEUE_COLUMNS} FROM task_queue ORDER BY position,created_at,id"
    ))?;
    let tasks = stmt
        .query_map([], queue_task_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tasks)
}
fn validate_task(t: &QueueTask) -> Result<()> {
    ensure!(
        !t.id.is_empty() && !t.video_id.is_empty(),
        "队列任务 ID 不能为空"
    );
    ensure!(
        matches!(
            t.status.as_str(),
            "queued" | "running" | "paused" | "completed" | "failed" | "cancelled"
        ),
        "未知队列状态"
    );
    ensure!(
        matches!(
            t.task_kind.as_str(),
            "full" | "extract" | "overview" | "detail"
        ),
        "未知任务类型"
    );
    ensure!(
        matches!(
            t.current_stage.as_str(),
            "idle"
                | "restart"
                | "extract"
                | "extract_committed"
                | "overview"
                | "detail"
                | "enrich"
                | "merge"
                | "completed"
                | "done"
        ),
        "未知任务阶段"
    );
    ensure!(
        t.progress.is_finite() && (0.0..=1.0).contains(&t.progress),
        "队列进度无效"
    );
    Ok(())
}
fn write_queue_task(conn: &Connection, t: &QueueTask, insert: bool) -> Result<()> {
    validate_task(t)?;
    if insert {
        conn.execute("INSERT INTO task_queue(id,video_id,project_id,task_kind,status,current_stage,progress,position,retry_count,error_message,created_at,updated_at,last_status_note,error_category,error_id,trigger_source,routing_override_json,override_vlm_workers,tokens_used,estimated_cost_rmb) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",params![t.id,t.video_id,t.project_id,t.task_kind,t.status,t.current_stage,t.progress,t.position,t.retry_count,t.error_message,t.created_at,t.updated_at,t.last_status_note,t.error_category,t.error_id,t.trigger_source,t.routing_override_json,t.override_vlm_workers,t.tokens_used,t.estimated_cost_rmb])?;
    } else {
        // Receipt columns are only incremented by record_task_usage, never overwritten by a
        // worker's older QueueTask snapshot during progress, pause or completion.
        let n = conn.execute("UPDATE task_queue SET status=?1,current_stage=?2,progress=?3,position=?4,retry_count=?5,error_message=?6,updated_at=?7,last_status_note=?10,error_category=?11,error_id=?12,trigger_source=?13,routing_override_json=?14,override_vlm_workers=?15 WHERE id=?8 AND video_id=?9",params![t.status,t.current_stage,t.progress,t.position,t.retry_count,t.error_message,t.updated_at,t.id,t.video_id,t.last_status_note,t.error_category,t.error_id,t.trigger_source,t.routing_override_json,t.override_vlm_workers])?;
        ensure!(n == 1, "队列任务不存在或视频不匹配");
    }
    Ok(())
}
fn recover_queue_conn(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE task_queue SET status='paused',updated_at=?1 WHERE status='running'",
        [now()],
    )?)
}
impl AppStore {
    pub fn list_schedule_rules(&self) -> Result<Vec<ScheduleRule>> {
        self.with_connection(|conn| {
            read_schedule_json(
                conn,
                "SELECT record_json FROM schedule_rules ORDER BY created_at,id",
            )
        })
    }
    pub fn get_schedule_rule(&self, id: &str) -> Result<Option<ScheduleRule>> {
        self.with_connection(|conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT record_json FROM schedule_rules WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            raw.map(|raw| serde_json::from_str(&raw).map_err(Into::into))
                .transpose()
        })
    }
    pub fn save_schedule_rule(&self, rule: &ScheduleRule) -> Result<()> {
        self.with_connection(|conn| {
            conn.execute("INSERT INTO schedule_rules(id,name,enabled,start_time,end_time,days_of_week_json,scope_kind,scope_value,sort_order,include_failed,override_model_enabled,override_routing_json,override_vlm_workers,max_videos_per_run,max_tokens_per_run,max_cost_rmb_per_run,consecutive_fail_limit,created_at,updated_at,record_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20) ON CONFLICT(id) DO UPDATE SET name=excluded.name,enabled=excluded.enabled,start_time=excluded.start_time,end_time=excluded.end_time,days_of_week_json=excluded.days_of_week_json,scope_kind=excluded.scope_kind,scope_value=excluded.scope_value,sort_order=excluded.sort_order,include_failed=excluded.include_failed,override_model_enabled=excluded.override_model_enabled,override_routing_json=excluded.override_routing_json,override_vlm_workers=excluded.override_vlm_workers,max_videos_per_run=excluded.max_videos_per_run,max_tokens_per_run=excluded.max_tokens_per_run,max_cost_rmb_per_run=excluded.max_cost_rmb_per_run,consecutive_fail_limit=excluded.consecutive_fail_limit,updated_at=excluded.updated_at,record_json=excluded.record_json",
                params![rule.id,rule.name,rule.enabled,rule.start_time,rule.end_time,serde_json::to_string(&rule.days_of_week)?,rule.scope_kind,rule.scope_value,rule.sort_order,rule.include_failed,rule.override_model_enabled,serde_json::to_string(&rule.override_routing)?,rule.override_vlm_workers,rule.max_videos_per_run,rule.max_tokens_per_run,rule.max_cost_rmb_per_run,rule.consecutive_fail_limit,rule.created_at,rule.updated_at,serde_json::to_string(rule)?])?;
            Ok(())
        })
    }
    pub fn delete_schedule_rule(&self, id: &str) -> Result<()> {
        self.with_connection(|conn| {
            ensure!(
                conn.execute("DELETE FROM schedule_rules WHERE id=?1", [id])? == 1,
                "定时规则不存在"
            );
            Ok(())
        })
    }
    pub fn list_schedule_runs(&self, limit: usize) -> Result<Vec<ScheduleRun>> {
        self.with_connection(|conn| read_schedule_json(conn, &format!("SELECT record_json FROM schedule_runs ORDER BY started_at DESC,rowid DESC LIMIT {}", limit.min(2000))))
    }
    pub fn get_schedule_run(&self, id: &str) -> Result<Option<ScheduleRun>> {
        self.with_connection(|conn| schedule_run_conn(conn, id))
    }
    pub(crate) fn active_schedule_runs(&self) -> Result<Vec<(ScheduleRun, ScheduleRule)>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT record_json,rule_snapshot_json FROM schedule_runs WHERE ended_at IS NULL ORDER BY started_at,rowid")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().map(|(run,rule)| Ok((serde_json::from_str(&run)?,serde_json::from_str(&rule)?))).collect()
        })
    }
    pub(crate) fn schedule_window_used(&self, rule_id: &str, key: &str) -> Result<bool> {
        self.with_connection(|conn| Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM schedule_runs WHERE rule_id=?1 AND window_key=?2 AND manual_trigger=0)", params![rule_id,key], |r| r.get(0))?))
    }
    /// Called with QueueManager's transition lock held: candidate selection, dedup, run and
    /// task inserts commit together, so neither manual dispatch nor an install can interleave.
    pub(crate) fn enqueue_schedule_run(
        &self,
        rule: &ScheduleRule,
        window_key: Option<&str>,
        window_ends_at: Option<&str>,
        manual: bool,
        excluded: &std::collections::HashSet<String>,
    ) -> Result<Option<ScheduleRun>> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let active: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM schedule_runs WHERE ended_at IS NULL)", [], |r| r.get(0))?;
            ensure!(!active, "已有定时运行正在执行或收尾，请稍后再试");
            if !manual && tx.query_row("SELECT EXISTS(SELECT 1 FROM schedule_runs WHERE rule_id=?1 AND window_key=?2 AND manual_trigger=0)", params![rule.id,window_key], |r| r.get::<_,bool>(0))? {
                return Ok(None);
            }
            let tasks = queue_tasks_conn(&tx)?;
            let mut candidates = schedule_candidates_conn(&tx, rule, &tasks)?;
            candidates.retain(|v| !excluded.contains(&v.id));
            if rule.max_videos_per_run > 0 {
                candidates.truncate(usize::try_from(rule.max_videos_per_run).unwrap_or(usize::MAX));
            }
            if candidates.is_empty() { return Ok(None); }
            let run = ScheduleRun {
                id: Uuid::new_v4().to_string(), rule_id: rule.id.clone(), rule_name: rule.name.clone(),
                started_at: now(), ended_at: None, status: "running".into(), videos_queued: candidates.len() as u64,
                videos_completed: 0, videos_failed: 0, tokens_used: 0, estimated_cost_rmb: 0.0,
                stop_reason: String::new(), consecutive_fails: 0, window_key: window_key.map(str::to_owned),
                window_ends_at: window_ends_at.map(str::to_owned), manual_trigger: manual,
            };
            write_schedule_run(&tx, &run, Some(rule))?;
            let mut position = tasks.iter().map(|t| t.position).max().unwrap_or(-1);
            for video in candidates {
                position = position.checked_add(1).context("队列位置超出范围")?;
                let task = QueueTask {
                    id: Uuid::new_v4().to_string(),video_id: video.id,project_id: video.project_id,
                    task_kind: "full".into(),status: "queued".into(),current_stage: "idle".into(),position,
                    trigger_source: format!("schedule:{}:{}", rule.id, run.id),
                    routing_override_json: if rule.override_model_enabled {Some(serde_json::to_string(&rule.override_routing)?)} else {None},
                    override_vlm_workers: rule.override_vlm_workers, created_at: now(),updated_at: now(),
                    ..Default::default()
                };
                write_queue_task(&tx, &task, true)?;
            }
            tx.commit()?;
            Ok(Some(run))
        })
    }
    pub(crate) fn record_task_usage(&self, task_id: &str, tokens: u64, cost: f64) -> Result<()> {
        ensure!(
            tokens <= i64::MAX as u64 && cost.is_finite() && cost >= 0.0,
            "模型计费回执无效"
        );
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let task = queue_task_conn(&tx, task_id)?.context("模型计费任务不存在")?;
            let total = task
                .tokens_used
                .checked_add(tokens)
                .filter(|n| *n <= i64::MAX as u64)
                .context("Token 回执超出范围")?;
            let total_cost = task.estimated_cost_rmb + cost;
            ensure!(total_cost.is_finite(), "费用回执超出范围");
            tx.execute(
                "UPDATE task_queue SET tokens_used=?2,estimated_cost_rmb=?3 WHERE id=?1",
                params![task_id, total, total_cost],
            )?;
            if let Some(run_id) = crate::scheduler::task_run_id(&task) {
                if let Some(mut run) = schedule_run_conn(&tx, run_id)? {
                    run.tokens_used = run
                        .tokens_used
                        .checked_add(tokens)
                        .filter(|n| *n <= i64::MAX as u64)
                        .context("定时 Token 回执超出范围")?;
                    run.estimated_cost_rmb += cost;
                    ensure!(run.estimated_cost_rmb.is_finite(), "定时费用回执超出范围");
                    write_schedule_run(&tx, &run, None)?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }
    /// Completion receipts are committed in actual worker-exit order, independent of queue
    /// positions (and once only). Pauses/cancellations are neither success nor failure.
    #[cfg(test)]
    pub(crate) fn record_schedule_completion(&self, task_id: &str) -> Result<()> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            record_schedule_completion_conn(&tx, task_id)?;
            tx.commit()?;
            Ok(())
        })
    }
    pub(crate) fn finish_queue_task(&self, task: &QueueTask) -> Result<()> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let mut task = task.clone();
            task.updated_at = now();
            write_queue_task(&tx, &task, false)?;
            record_schedule_completion_conn(&tx, &task.id)?;
            tx.commit()?;
            Ok(())
        })
    }
    pub(crate) fn wind_down_schedule_run(
        &self,
        run_id: &str,
        status: &str,
        reason: &str,
    ) -> Result<ScheduleRun> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let mut run = schedule_run_conn(&tx, run_id)?.context("定时运行不存在")?;
            if run.ended_at.is_none() && (run.status == "running" || status == "stopped_manual") {
                run.status = status.into(); run.stop_reason = reason.into();
                write_schedule_run(&tx, &run, None)?;
            }
            tx.execute("UPDATE task_queue SET status='paused',last_status_note=?2,updated_at=?3 WHERE trigger_source=?1 AND status='queued'", params![format!("schedule:{}:{}",run.rule_id,run.id),reason,now()])?;
            tx.commit()?;
            Ok(run)
        })
    }
    pub(crate) fn end_schedule_run_if_idle(&self, run_id: &str, live: bool) -> Result<()> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let mut run = schedule_run_conn(&tx, run_id)?.context("定时运行不存在")?;
            let pending: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM task_queue WHERE trigger_source=?1 AND status IN ('queued','running'))", [format!("schedule:{}:{}",run.rule_id,run.id)], |r| r.get(0))?;
            if run.ended_at.is_none() && !live && !pending {
                run.ended_at = Some(now());
                if run.status == "running" {
                    if run.videos_completed + run.videos_failed >= run.videos_queued {
                        run.status = "completed".into();
                        run.stop_reason = "全部候选任务已处理".into();
                    } else {
                        run.status = "stopped_manual".into();
                        run.stop_reason = "队列任务已被手动暂停、取消或移除，已保留可续跑断点".into();
                    }
                }
                write_schedule_run(&tx, &run, None)?;
            }
            tx.commit()?;
            Ok(())
        })
    }
}

fn record_schedule_completion_conn(conn: &Connection, task_id: &str) -> Result<()> {
    if let Some(task) = queue_task_conn(conn, task_id)? {
        if let Some(run_id) = crate::scheduler::task_run_id(&task) {
            if matches!(task.status.as_str(),"completed" | "failed") && conn.execute("UPDATE task_queue SET completion_recorded=1 WHERE id=?1 AND completion_recorded=0",[task_id])? == 1 {
                if let Some(mut run) = schedule_run_conn(conn,run_id)? {
                    if task.status == "completed" {run.videos_completed += 1;run.consecutive_fails = 0;}
                    else {run.videos_failed += 1;run.consecutive_fails = run.consecutive_fails.saturating_add(1);}
                    write_schedule_run(conn,&run,None)?;
                }
            }
        }
    }
    Ok(())
}

fn read_schedule_json<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    sql: &str,
) -> Result<Vec<T>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
        .collect()
}
fn schedule_run_conn(conn: &Connection, id: &str) -> Result<Option<ScheduleRun>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT record_json FROM schedule_runs WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|raw| serde_json::from_str(&raw).map_err(Into::into))
        .transpose()
}
fn write_schedule_run(
    conn: &Connection,
    r: &ScheduleRun,
    rule: Option<&ScheduleRule>,
) -> Result<()> {
    if let Some(rule) = rule {
        conn.execute("INSERT INTO schedule_runs(id,rule_id,rule_name,started_at,ended_at,status,videos_queued,videos_completed,videos_failed,tokens_used,estimated_cost_rmb,stop_reason,consecutive_fails,window_key,window_ends_at,manual_trigger,rule_snapshot_json,record_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)", params![r.id,r.rule_id,r.rule_name,r.started_at,r.ended_at,r.status,r.videos_queued,r.videos_completed,r.videos_failed,r.tokens_used,r.estimated_cost_rmb,r.stop_reason,r.consecutive_fails,r.window_key,r.window_ends_at,r.manual_trigger,serde_json::to_string(rule)?,serde_json::to_string(r)?])?;
    } else {
        ensure!(conn.execute("UPDATE schedule_runs SET ended_at=?2,status=?3,videos_completed=?4,videos_failed=?5,tokens_used=?6,estimated_cost_rmb=?7,stop_reason=?8,consecutive_fails=?9,record_json=?10 WHERE id=?1", params![r.id,r.ended_at,r.status,r.videos_completed,r.videos_failed,r.tokens_used,r.estimated_cost_rmb,r.stop_reason,r.consecutive_fails,serde_json::to_string(r)?])? == 1, "定时运行不存在");
    }
    Ok(())
}

fn schedule_candidates_conn(
    conn: &Connection,
    rule: &ScheduleRule,
    tasks: &[QueueTask],
) -> Result<Vec<VideoRecord>> {
    let folder = if rule.scope_kind == "folder" {
        Some(fs::canonicalize(&rule.scope_value).context("定时目录已不存在")?)
    } else {
        None
    };
    let mut candidates: Vec<_> = all_videos(conn)?
        .into_iter()
        .filter(|v| {
            let eligible = v.status == "idle"
                || (rule.include_failed
                    && matches!(
                        v.status.as_str(),
                        "error" | "failed" | "paused" | "cancelled" | "extracted" | "overview_done"
                    ));
            eligible
                && Path::new(&v.file_path).is_file()
                && !tasks.iter().any(|t| {
                    t.video_id == v.id
                        && matches!(t.status.as_str(), "queued" | "running" | "paused")
                })
                && match rule.scope_kind.as_str() {
                    "project" => v.project_id == rule.scope_value,
                    "folder" => fs::canonicalize(&v.file_path)
                        .ok()
                        .zip(folder.as_ref())
                        .is_some_and(|(path, root)| path.starts_with(root)),
                    "all" => true,
                    _ => false,
                }
        })
        .collect();
    candidates.sort_by(|a, b| {
        let order = match rule.sort_order.as_str() {
            "newest_first" => b.created_at.cmp(&a.created_at),
            "oldest_first" => a.created_at.cmp(&b.created_at),
            "failed_first" => (a.status == "idle")
                .cmp(&(b.status == "idle"))
                .then_with(|| a.created_at.cmp(&b.created_at)),
            _ => a
                .meta
                .as_ref()
                .map(|m| m.duration)
                .filter(|n| n.is_finite())
                .unwrap_or(f64::MAX)
                .total_cmp(
                    &b.meta
                        .as_ref()
                        .map(|m| m.duration)
                        .filter(|n| n.is_finite())
                        .unwrap_or(f64::MAX),
                ),
        };
        order
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(candidates)
}

pub fn collect_all_tags(r: &VideoRecord) -> Vec<String> {
    let mut tags = r.manual_tags.clone();
    if let Some(e) = &r.enriched {
        tags.extend(e.merged_tags.clone());
    }
    if let Some(o) = &r.overview {
        tags.extend(o.tags.clone());
    }
    for d in &r.detail_results {
        tags.extend(d.extra_tags.clone());
    }
    unique_strings(&tags)
}
fn unique_strings(values: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    values
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
        .map(str::to_owned)
        .collect()
}
fn build_ocr_text(r: &VideoRecord) -> String {
    r.detail_results
        .iter()
        .flat_map(|d| d.visible_text.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n")
}
fn build_search_text(r: &VideoRecord) -> String {
    let mut parts = vec![r.filename.clone(), r.file_path.clone()];
    parts.extend(collect_all_tags(r));
    if let Some(o) = &r.overview {
        parts.extend([o.title.clone(), o.overall_summary.clone()]);
        parts.extend(o.timeline.iter().map(|e| e.summary.clone()));
        for h in &o.highlights {
            parts.extend([h.title.clone(), h.reason.clone()]);
        }
    }
    for d in &r.detail_results {
        parts.extend([d.label.clone(), d.detailed_description.clone()]);
        parts.extend(d.key_details.clone());
        parts.extend(d.visible_text.clone());
        parts.extend(d.objects_and_subjects.clone());
    }
    if let Some(e) = &r.enriched {
        parts.push(e.enriched_summary.clone());
        parts.extend(e.key_takeaways.clone());
    }
    parts.join("\n")
}
fn video_usage(r: &VideoRecord) -> (u64, f64) {
    let mut tokens = 0_u64;
    let mut cost = 0.0;
    if let Some(o) = &r.overview {
        tokens = tokens.saturating_add(o.usage.total_tokens);
        cost += o.estimated_cost_rmb;
    }
    for d in &r.detail_results {
        tokens = tokens.saturating_add(d.usage.total_tokens);
        cost += d.estimated_cost_rmb;
    }
    if let Some(e) = &r.enriched {
        tokens = tokens.saturating_add(e.usage.total_tokens);
        cost += e.estimated_cost_rmb;
    }
    (tokens, cost)
}
fn video_title(r: &VideoRecord) -> String {
    r.overview
        .as_ref()
        .map(|o| o.title.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&r.filename)
        .into()
}
fn file_name(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn slug(s: &str) -> String {
    let text: String = s
        .chars()
        .take(48)
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let text = text.trim_matches('_');
    if text.is_empty() {
        "video".into()
    } else {
        text.into()
    }
}

pub fn render_markdown_report(r: &VideoRecord) -> String {
    let mut md = format!("# {}\n\n- **源文件**：`{}`\n", video_title(r), r.file_path);
    if let Some(m) = &r.meta {
        md.push_str(&format!(
            "- **视频规格**：`{}`（{:.1}s） · {}×{} · {:.2} fps · {} · {:.2} MB\n",
            fmt_clock(m.duration),
            m.duration,
            m.width,
            m.height,
            m.fps,
            m.codec,
            m.size_mb
        ));
    }
    let tags = collect_all_tags(r);
    if !tags.is_empty() {
        md.push_str(&format!(
            "- **标签**：{}\n",
            tags.iter()
                .map(|t| format!("`{t}`"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    md.push('\n');
    if let Some(e) = &r.enriched {
        md.push_str(&format!(
            "## 完整视频描述（融合细节增强版）\n\n{}\n\n",
            e.enriched_summary
        ));
        if !e.key_takeaways.is_empty() {
            md.push_str("### 核心亮点与检索要点\n\n");
            for t in &e.key_takeaways {
                md.push_str(&format!("- {t}\n"));
            }
            md.push('\n');
        }
    }
    if let Some(o) = &r.overview {
        md.push_str(&format!(
            "## 第一阶段：总览描述\n\n{}\n\n",
            o.overall_summary
        ));
        if !o.timeline.is_empty() {
            md.push_str("### 时间线脉络\n\n");
            for e in &o.timeline {
                md.push_str(&format!(
                    "- **{} ~ {}**：{}\n",
                    fmt_clock(e.start_sec),
                    fmt_clock(e.end_sec),
                    e.summary
                ));
            }
            md.push('\n');
        }
        if !o.highlights.is_empty() {
            md.push_str("### 精彩片段标注\n\n");
            for h in &o.highlights {
                md.push_str(&format!(
                    "- **{} ~ {} · {}**：{}\n",
                    fmt_clock(h.start_sec),
                    fmt_clock(h.end_sec),
                    h.title,
                    h.reason
                ));
            }
            md.push('\n');
        }
    }
    if !r.detail_results.is_empty() {
        md.push_str("## 第二阶段：细节片段高清精看\n\n");
    }
    for (i, d) in r.detail_results.iter().enumerate() {
        md.push_str(&format!(
            "### {}. {}（{} ~ {}）\n\n> 挑出原因：{}\n\n{}\n\n",
            i + 1,
            d.label,
            fmt_clock(d.start_sec),
            fmt_clock(d.end_sec),
            d.reason,
            d.detailed_description
        ));
        if !d.key_details.is_empty() {
            md.push_str("**关键细节**：\n");
            for k in &d.key_details {
                md.push_str(&format!("- {k}\n"));
            }
            md.push('\n');
        }
        if !d.visible_text.is_empty() {
            md.push_str(&format!(
                "**画面文字 / 标牌**：{}\n\n",
                d.visible_text.join(" / ")
            ));
        }
        if !d.objects_and_subjects.is_empty() {
            md.push_str(&format!(
                "**细节主体与元素**：{}\n\n",
                d.objects_and_subjects.join("、")
            ));
        }
    }
    md
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod store_tests;
