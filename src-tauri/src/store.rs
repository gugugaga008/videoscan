//! SQLite persistence for settings, video library records, search index, and Markdown report export.

use crate::frame_picker::fmt_clock;
use crate::models::{AppSettings, VideoRecord};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct AppStore {
    db_path: PathBuf,
    conn: Mutex<Connection>,
}

impl AppStore {
    pub fn open(app_data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(app_data_dir)?;
        let db_path = app_data_dir.join("videoscan.db");
        let conn = Connection::open(&db_path)
            .with_context(|| format!("无法打开数据库: {}", db_path.display()))?;

        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS videos (
                id TEXT PRIMARY KEY,
                file_path TEXT UNIQUE NOT NULL,
                filename TEXT NOT NULL,
                status TEXT NOT NULL,
                record_json TEXT NOT NULL,
                search_text TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_videos_updated ON videos(updated_at DESC);
            "#,
        )?;

        Ok(Self {
            db_path,
            conn: Mutex::new(conn),
        })
    }

    pub fn default_workspace_dir(&self) -> PathBuf {
        self.db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("workspace")
    }

    pub fn load_settings(&self) -> AppSettings {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .ok();

        let mut settings = raw
            .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
            .unwrap_or_default();

        if settings.workspace_dir.trim().is_empty() {
            settings.workspace_dir = self.default_workspace_dir().to_string_lossy().to_string();
        }
        settings
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let val = serde_json::to_string(settings)?;
        conn.execute(
            "INSERT INTO settings(key, value) VALUES('app_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![val],
        )?;
        Ok(())
    }

    pub fn upsert_video(&self, record: &VideoRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(record)?;
        let search_text = build_search_text(record);
        conn.execute(
            r#"
            INSERT INTO videos (id, file_path, filename, status, record_json, search_text, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(id) DO UPDATE SET
                file_path = excluded.file_path,
                filename = excluded.filename,
                status = excluded.status,
                record_json = excluded.record_json,
                search_text = excluded.search_text,
                updated_at = excluded.updated_at
            "#,
            params![
                record.id,
                record.file_path,
                record.filename,
                record.status,
                json,
                search_text,
                record.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_video(&self, id: &str) -> Result<Option<VideoRecord>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT record_json FROM videos WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .ok();
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn get_video_by_path(&self, file_path: &str) -> Result<Option<VideoRecord>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT record_json FROM videos WHERE file_path = ?1",
                params![file_path],
                |row| row.get(0),
            )
            .ok();
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn list_videos(&self, query: Option<&str>, tag: Option<&str>) -> Result<Vec<VideoRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT record_json, search_text FROM videos ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let json: String = row.get(0)?;
            let search: String = row.get(1)?;
            Ok((json, search))
        })?;

        let q_lower = query
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let tag_filter = tag
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut results = Vec::new();
        for row in rows.flatten() {
            let (json, search) = row;
            if let Some(ref q) = q_lower {
                if !search.to_ascii_lowercase().contains(q) {
                    continue;
                }
            }
            if let Ok(rec) = serde_json::from_str::<VideoRecord>(&json) {
                if let Some(ref tf) = tag_filter {
                    let has_tag = collect_all_tags(&rec)
                        .into_iter()
                        .any(|t| t.to_ascii_lowercase() == *tf);
                    if !has_tag {
                        continue;
                    }
                }
                results.push(rec);
            }
        }
        Ok(results)
    }

    pub fn delete_video(&self, id: &str, delete_artifacts: bool) -> Result<()> {
        let rec = self.get_video(id)?;
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM videos WHERE id = ?1", params![id])?;
        if delete_artifacts {
            if let Some(r) = rec {
                let p = Path::new(&r.output_dir);
                if p.exists() && p.is_dir() {
                    let _ = fs::remove_dir_all(p);
                }
            }
        }
        Ok(())
    }
}

pub fn collect_all_tags(rec: &VideoRecord) -> Vec<String> {
    let mut tags = Vec::new();
    if let Some(ref en) = rec.enriched {
        for t in &en.merged_tags {
            if !tags.contains(t) {
                tags.push(t.clone());
            }
        }
    }
    if let Some(ref ov) = rec.overview {
        for t in &ov.tags {
            if !tags.contains(t) {
                tags.push(t.clone());
            }
        }
    }
    for d in &rec.detail_results {
        for t in &d.extra_tags {
            if !tags.contains(t) {
                tags.push(t.clone());
            }
        }
    }
    tags
}

fn build_search_text(rec: &VideoRecord) -> String {
    let mut parts = vec![rec.filename.clone(), rec.file_path.clone()];
    if let Some(ref ov) = rec.overview {
        parts.push(ov.title.clone());
        parts.push(ov.overall_summary.clone());
        parts.extend(ov.tags.clone());
        for ev in &ov.timeline {
            parts.push(ev.summary.clone());
        }
        for h in &ov.highlights {
            parts.push(h.title.clone());
            parts.push(h.reason.clone());
        }
    }
    for d in &rec.detail_results {
        parts.push(d.label.clone());
        parts.push(d.detailed_description.clone());
        parts.extend(d.key_details.clone());
        parts.extend(d.visible_text.clone());
        parts.extend(d.objects_and_subjects.clone());
        parts.extend(d.extra_tags.clone());
    }
    if let Some(ref en) = rec.enriched {
        parts.push(en.enriched_summary.clone());
        parts.extend(en.merged_tags.clone());
        parts.extend(en.key_takeaways.clone());
    }
    parts.join("\n")
}

pub fn render_markdown_report(rec: &VideoRecord) -> String {
    let mut md = String::new();
    let title = rec
        .overview
        .as_ref()
        .map(|o| o.title.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&rec.filename);

    md.push_str(&format!("# {}\n\n", title));
    md.push_str(&format!("- **源文件**：`{}`\n", rec.file_path));
    if let Some(ref m) = rec.meta {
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
    let tags = collect_all_tags(rec);
    if !tags.is_empty() {
        md.push_str(&format!(
            "- **标签**：{}\n",
            tags.iter()
                .map(|t| format!("`{}`", t))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    md.push('\n');

    if let Some(ref en) = rec.enriched {
        md.push_str("## 完整视频描述（融合细节增强版）\n\n");
        md.push_str(&en.enriched_summary);
        md.push_str("\n\n");
        if !en.key_takeaways.is_empty() {
            md.push_str("### 核心亮点与检索要点\n\n");
            for item in &en.key_takeaways {
                md.push_str(&format!("- {}\n", item));
            }
            md.push('\n');
        }
    }

    if let Some(ref ov) = rec.overview {
        md.push_str("## 第一阶段：总览描述\n\n");
        md.push_str(&ov.overall_summary);
        md.push_str("\n\n");

        if !ov.timeline.is_empty() {
            md.push_str("### 时间线脉络\n\n");
            for ev in &ov.timeline {
                md.push_str(&format!(
                    "- **{} ~ {}**：{}\n",
                    fmt_clock(ev.start_sec),
                    fmt_clock(ev.end_sec),
                    ev.summary
                ));
            }
            md.push('\n');
        }

        if !ov.highlights.is_empty() {
            md.push_str("### 精彩片段标注\n\n");
            for h in &ov.highlights {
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

    if !rec.detail_results.is_empty() {
        md.push_str("## 第二阶段：细节片段高清精看\n\n");
        for (i, d) in rec.detail_results.iter().enumerate() {
            md.push_str(&format!(
                "### {}. {}（{} ~ {}）\n\n",
                i + 1,
                d.label,
                fmt_clock(d.start_sec),
                fmt_clock(d.end_sec)
            ));
            md.push_str(&format!("> 挑出原因：{}\n\n", d.reason));
            md.push_str(&d.detailed_description);
            md.push_str("\n\n");
            if !d.key_details.is_empty() {
                md.push_str("**关键细节**：\n");
                for k in &d.key_details {
                    md.push_str(&format!("- {}\n", k));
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
    }

    md
}
