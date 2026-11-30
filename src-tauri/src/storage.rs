//! Filesystem half of AppStore: bootstrap, verified migrations, cleanup and portable backups.
use super::*;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

/// Fingerprint = SHA256(little-endian u64 file length || first 64 KiB || last 64 KiB).
/// For a short file the two windows deliberately overlap, giving one deterministic definition.
pub fn compute_edge_hash(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("无法读取视频指纹：{}", path.display()))?;
    let before = file.metadata()?;
    ensure!(before.is_file(), "指纹源不是普通文件");
    let size = before.len();
    let count = size.min(64 * 1024) as usize;
    let mut buffer = vec![0; count];
    let mut hash = Sha256::new();
    hash.update(size.to_le_bytes());
    file.read_exact(&mut buffer)?;
    hash.update(&buffer);
    file.seek(SeekFrom::Start(size.saturating_sub(count as u64)))?;
    file.read_exact(&mut buffer)?;
    hash.update(&buffer);
    let after = file.metadata()?;
    ensure!(
        before.len() == after.len() && before.modified().ok() == after.modified().ok(),
        "计算指纹时视频文件发生变化，请重试"
    );
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", unc)
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).into()
    }
}
pub(super) fn normalized_path(path: &Path) -> String {
    let text = display_path(path).replace('\\', "/");
    let text = text.trim_end_matches('/').to_string();
    #[cfg(windows)]
    {
        text.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        text
    }
}
fn same_path(a: &Path, b: &Path) -> bool {
    normalized_path(a) == normalized_path(b)
}
fn is_within(path: &Path, parent: &Path) -> bool {
    let p = normalized_path(path);
    let root = normalized_path(parent);
    p == root || p.starts_with(&format!("{root}/"))
}
fn probe_directory(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "数据目录须为绝对路径");
    fs::create_dir_all(path).with_context(|| format!("无法创建目录：{}", path.display()))?;
    let path = fs::canonicalize(path)?;
    let probe = path.join(format!(".videoscan-write-test-{}", Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        f.write_all(b"VideoScan")?;
        f.sync_all()?;
        drop(f);
        ensure!(fs::read(&probe)? == b"VideoScan", "目录读写校验失败");
        Ok(())
    })();
    let _ = fs::remove_file(&probe);
    result.with_context(|| format!("目录不可读写：{}", path.display()))?;
    Ok(path)
}
fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().context("文件没有父目录")?;
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".videoscan-write-{}", Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path).with_context(|| format!("无法原子替换文件：{}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
pub(super) fn write_bootstrap(dir: &Path, config: &BootstrapConfig) -> Result<()> {
    atomic_write(
        &dir.join("bootstrap.json"),
        &serde_json::to_vec_pretty(config)?,
    )
}

impl AppStore {
    /// Real application entry point; only bootstrap.json remains in the system app-data root.
    pub fn from_bootstrap(app_data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(app_data_dir)?;
        let app_data = fs::canonicalize(app_data_dir)?;
        let bootstrap_path = app_data.join("bootstrap.json");
        let config = fs::read(&bootstrap_path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<BootstrapConfig>(&raw).ok());
        let fallback = app_data.join("data");
        let requested = config
            .as_ref()
            .map(|c| PathBuf::from(&c.data_dir))
            .filter(|p| p.is_absolute());
        let root = match requested.as_deref().and_then(|p| probe_directory(p).ok()) {
            Some(root) => root,
            None => probe_directory(&fallback)?,
        };
        // An MVP library lived next to bootstrap.json. Preserve it on the first v1 launch.
        if !root.join("videoscan.db").exists()
            && app_data.join("videoscan.db").is_file()
            && !same_path(&root, &app_data)
        {
            migrate_legacy_root(&app_data, &root)?;
        }
        let store = Self::open(&root)?;
        {
            let mut inner = store.lock()?;
            inner.bootstrap_dir = Some(app_data.clone());
            let mut settings = read_settings(inner.conn()?)?;
            apply_location(&mut settings, &root);
            if let Some(c) = config {
                if matches!(c.storage_layout.as_str(), "by_project" | "flat") {
                    settings.storage.storage_layout = c.storage_layout;
                }
            }
            write_settings(inner.conn()?, &settings)?;
            write_bootstrap(
                &app_data,
                &BootstrapConfig {
                    data_dir: display_path(&root),
                    storage_layout: settings.storage.storage_layout,
                },
            )?;
        }
        Ok(store)
    }

    /// Copy + verify, rewrite paths, then publish the bootstrap pointer. Old data is retained.
    pub fn change_data_dir(&self, new_dir: &Path, migrate_existing: bool) -> Result<PathBuf> {
        let mut inner = self.lock()?;
        let old_root = inner.data_dir().to_path_buf();
        let new_root = probe_directory(new_dir)?;
        if same_path(&old_root, &new_root) {
            return Ok(new_root);
        }
        ensure!(
            !is_within(&new_root, &old_root) && !is_within(&old_root, &new_root),
            "新旧数据目录不能互为子目录"
        );
        ensure!(
            inner.conn()?.query_row(
                "SELECT COUNT(*) FROM task_queue WHERE status='running'",
                [],
                |r| r.get::<_, i64>(0)
            )? == 0,
            "请先暂停运行中的任务再更改目录"
        );
        if !migrate_existing {
            let was_new = !new_root.join("videoscan.db").exists();
            let conn = open_connection(&new_root.join("videoscan.db"))?;
            if was_new {
                let mut settings = read_settings(inner.conn()?)?;
                settings.storage.data_dir = display_path(&new_root);
                settings.workspace_dir = display_path(&new_root.join("projects"));
                let tx = conn.unchecked_transaction()?;
                tx.execute("DELETE FROM providers", [])?;
                for p in providers_conn(inner.conn()?)? {
                    write_provider(&tx, &p)?;
                }
                write_settings(&tx, &settings)?;
                tx.commit()?;
            }
            let mut settings = read_settings(&conn)?;
            apply_location(&mut settings, &new_root);
            write_settings(&conn, &settings)?;
            if let Some(dir) = &inner.bootstrap_dir {
                write_bootstrap(
                    dir,
                    &BootstrapConfig {
                        data_dir: display_path(&new_root),
                        storage_layout: settings.storage.storage_layout,
                    },
                )?;
            }
            inner.conn = Some(conn);
            inner.db_path = new_root.join("videoscan.db");
            return Ok(new_root);
        }
        ensure!(
            fs::read_dir(&new_root)?.next().is_none(),
            "迁移目标必须是空目录，以免覆盖已有数据"
        );
        let old_db = inner.db_path.clone();
        checkpoint(inner.conn()?)?;
        let old_conn = inner.conn.take().context("数据库连接不可用")?;
        if let Err((conn, err)) = old_conn.close() {
            inner.conn = Some(conn);
            return Err(err.into());
        }
        let staging = new_root.join(format!(".videoscan-migration-{}", Uuid::new_v4()));
        let mut published = Vec::<PathBuf>::new();
        let result = (|| -> Result<Connection> {
            fs::create_dir(&staging)?;
            copy_data_tree(&old_root, &staging)?;
            let staged_conn = open_connection(&staging.join("videoscan.db"))?;
            rebase_database(&staged_conn, &old_root, &new_root, &staging)?;
            checkpoint(&staged_conn)?;
            staged_conn.close().map_err(|(_, e)| e)?;
            for entry in fs::read_dir(&staging)? {
                let entry = entry?;
                let dest = new_root.join(entry.file_name());
                ensure!(!dest.exists(), "迁移目标文件已存在：{}", dest.display());
                fs::rename(entry.path(), &dest)?;
                published.push(dest);
            }
            fs::remove_dir(&staging)?;
            let conn = open_connection(&new_root.join("videoscan.db"))?;
            let settings = read_settings(&conn)?;
            // Last fallible publication step: the live store still points to the old root on failure.
            if let Some(dir) = &inner.bootstrap_dir {
                write_bootstrap(
                    dir,
                    &BootstrapConfig {
                        data_dir: display_path(&new_root),
                        storage_layout: settings.storage.storage_layout,
                    },
                )?;
            }
            Ok(conn)
        })();
        match result {
            Ok(conn) => {
                inner.conn = Some(conn);
                inner.db_path = new_root.join("videoscan.db");
                Ok(new_root)
            }
            Err(error) => {
                // Only files created by this attempt are eligible for rollback; never touch old data.
                for path in published.into_iter().rev() {
                    let _ = if path.is_dir() {
                        fs::remove_dir_all(path)
                    } else {
                        fs::remove_file(path)
                    };
                }
                let _ = fs::remove_dir_all(&staging);
                inner.conn =
                    Some(open_connection(&old_db).context("迁移失败且旧数据库无法重新打开")?);
                Err(error.context("迁移未完成，原数据目录保持有效"))
            }
        }
    }

    pub fn set_video_cover(&self, video_id: &str, frame_path: &str) -> Result<VideoRecord> {
        let inner = self.lock()?;
        let tx = inner.conn()?.unchecked_transaction()?;
        let mut r = require_video(&tx, video_id)?;
        let source = fs::canonicalize(frame_path).context("封面帧不存在")?;
        let known = r
            .extraction
            .as_ref()
            .into_iter()
            .flat_map(|e| e.frames.iter().chain(&e.rejected_frames))
            .chain(r.detail_results.iter().flat_map(|d| d.frames.iter()))
            .any(|f| {
                same_path(Path::new(&f.path), &source)
                    || fs::canonicalize(&f.path)
                        .ok()
                        .is_some_and(|p| same_path(&p, &source))
            });
        ensure!(known, "只能从该视频的已保存抽帧中选择封面");
        let output = managed_output(inner.data_dir(), &r)?;
        fs::create_dir_all(&output)?;
        let dest = output.join("cover.jpg");
        if !same_path(&source, &dest) {
            let image = image::open(&source).context("封面帧不是有效图片")?;
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 92)
                .encode_image(&image)?;
            atomic_write(&dest, &bytes)?;
        }
        r.cover_path = display_path(&dest);
        if let Some(e) = &mut r.extraction {
            e.cover_path = r.cover_path.clone();
        }
        r.updated_at = now();
        upsert_video_conn(&tx, &r)?;
        tx.commit()?;
        Ok(r)
    }

    pub fn get_storage_stats(&self) -> Result<StorageStats> {
        let inner = self.lock()?;
        let mut s = StorageStats {
            data_dir: display_path(inner.data_dir()),
            ..Default::default()
        };
        for entry in WalkDir::new(inner.data_dir()).follow_links(false) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let bytes = entry.metadata()?.len();
            s.total_bytes += bytes;
            let path = entry.path();
            let name = file_name(path).to_ascii_lowercase();
            let components: Vec<_> = path
                .strip_prefix(inner.data_dir())?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
                .collect();
            if name == "videoscan.db" || name.starts_with("videoscan.db-") {
                s.database_bytes += bytes;
            } else if name == "cover.jpg" || name == "cover.png" {
                s.covers_bytes += bytes;
            } else if is_sheet(&name) {
                s.sheets_bytes += bytes;
            } else if components.iter().any(|p| p == "exports") {
                s.exports_bytes += bytes;
            } else if components.iter().any(|p| p == "rejected_frames") {
                s.rejected_frames_bytes += bytes;
            } else if components.iter().any(|p| p == "frames") {
                s.frames_bytes += bytes;
            } else if components.iter().any(|p| p == "detail_segments") && is_jpg(path) {
                s.detail_frames_bytes += bytes;
            } else if matches!(
                path.extension()
                    .and_then(|s| s.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("md" | "json")
            ) {
                s.reports_bytes += bytes;
            } else {
                s.other_bytes += bytes;
            }
        }
        Ok(s)
    }

    pub fn cleanup_intermediate_frames(&self, project_id: Option<&str>) -> Result<CleanupResult> {
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let records = all_videos(conn)?;
        if let Some(id) = project_id {
            require_project(conn, id)?;
        }
        let mut protected = BTreeSet::new();
        protected.insert(normalized_path(&inner.db_path));
        for r in &records {
            protected.insert(normalized_path(Path::new(&r.file_path)));
            if !r.cover_path.is_empty() {
                protected.insert(normalized_path(Path::new(&r.cover_path)));
            }
            if let Some(e) = &r.extraction {
                if !e.cover_path.is_empty() {
                    protected.insert(normalized_path(Path::new(&e.cover_path)));
                }
                for p in &e.contact_sheets {
                    protected.insert(normalized_path(Path::new(p)));
                }
            }
            for d in &r.detail_results {
                for p in &d.contact_sheets {
                    protected.insert(normalized_path(Path::new(p)));
                }
            }
            for c in &r.exported_clips {
                protected.insert(normalized_path(Path::new(&c.path)));
            }
        }
        let mut candidates = BTreeMap::new();
        for r in records
            .iter()
            .filter(|r| project_id.is_none_or(|id| r.project_id == id))
        {
            ensure!(
                !matches!(r.status.as_str(), "extracting" | "detailing"),
                "视频正在抽帧，请先暂停任务"
            );
            if !Path::new(&r.output_dir).exists() {
                continue;
            }
            let output = managed_output(inner.data_dir(), r)?;
            for e in WalkDir::new(&output).follow_links(false) {
                let e = e?;
                if e.file_type().is_file()
                    && cleanup_candidate(e.path())
                    && !protected.contains(&normalized_path(e.path()))
                {
                    candidates.insert(normalized_path(e.path()), e.path().to_path_buf());
                }
            }
        }
        let mut result = CleanupResult::default();
        for path in candidates.into_values() {
            let meta = fs::symlink_metadata(&path)?;
            if !meta.is_file() {
                continue;
            }
            fs::remove_file(&path).with_context(|| format!("无法清理帧：{}", path.display()))?;
            result.deleted_files += 1;
            result.freed_bytes += meta.len();
        }
        Ok(result)
    }

    pub fn export_data_backup(&self, dest_zip_path: &Path) -> Result<String> {
        ensure!(
            dest_zip_path
                .extension()
                .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("zip")),
            "备份文件须使用 .zip 扩展名"
        );
        let inner = self.lock()?;
        let conn = inner.conn()?;
        let destination = if dest_zip_path.is_absolute() {
            dest_zip_path.to_path_buf()
        } else {
            std::env::current_dir()?.join(dest_zip_path)
        };
        let parent = destination.parent().context("备份目标无效")?;
        fs::create_dir_all(parent)?;
        let destination =
            fs::canonicalize(parent)?.join(destination.file_name().context("备份文件名无效")?);
        let temp = parent.join(format!(".videoscan-backup-{}.zip", Uuid::new_v4()));
        let snapshot = inner
            .data_dir()
            .join(format!(".videoscan-snapshot-{}.db", Uuid::new_v4()));
        let result = (|| -> Result<()> {
            // VACUUM INTO is a transactionally consistent SQLite snapshot, including WAL contents.
            conn.execute("VACUUM INTO ?1", [display_path(&snapshot)])?;
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            let mut zip = ZipWriter::new(file);
            let options = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o600);
            zip.start_file("videoscan.db", options)?;
            std::io::copy(&mut File::open(&snapshot)?, &mut zip)?;
            let mut add = |name: &str, bytes: &[u8]| -> Result<()> {
                zip.start_file(name, options)?;
                zip.write_all(bytes)?;
                Ok(())
            };
            add(
                "config/settings.json",
                &serde_json::to_vec_pretty(&read_settings(conn)?)?,
            )?;
            add(
                "config/providers.json",
                &serde_json::to_vec_pretty(&providers_conn(conn)?)?,
            )?;
            let mut projects = Vec::new();
            let mut stmt = conn.prepare("SELECT id FROM projects ORDER BY id")?;
            for id in stmt.query_map([], |r| r.get::<_, String>(0))? {
                projects.push(require_project(conn, &id?)?);
            }
            add("projects.json", &serde_json::to_vec_pretty(&projects)?)?;
            add(
                "prompt_presets.json",
                &serde_json::to_vec_pretty(&presets_conn(conn)?)?,
            )?;
            let mut tags = BTreeMap::<String, Vec<String>>::new();
            for (i, r) in all_videos(conn)?.iter().enumerate() {
                tags.insert(r.id.clone(), collect_all_tags(r));
                let dir = format!("reports/{:05}_{}", i + 1, slug(&r.id));
                add(
                    &format!("{dir}/report.json"),
                    &serde_json::to_vec_pretty(r)?,
                )?;
                add(
                    &format!("{dir}/report.md"),
                    render_markdown_report(r).as_bytes(),
                )?;
                let selected = Path::new(&r.output_dir).join("selected.json");
                if selected.is_file() && !fs::symlink_metadata(&selected)?.file_type().is_symlink()
                {
                    add(&format!("{dir}/selected.json"), &fs::read(selected)?)?;
                }
            }
            add("tags.json", &serde_json::to_vec_pretty(&tags)?)?;
            let archive = zip.finish()?;
            archive.sync_all()?;
            drop(archive);
            // Check CRCs before replacing a previous backup.
            let mut archive = zip::ZipArchive::new(File::open(&temp)?)?;
            for i in 0..archive.len() {
                std::io::copy(&mut archive.by_index(i)?, &mut std::io::sink())?;
            }
            drop(archive);
            fs::rename(&temp, &destination)?;
            Ok(())
        })();
        let _ = fs::remove_file(&snapshot);
        let _ = fs::remove_file(&temp);
        result?;
        Ok(display_path(&destination))
    }
}

fn checkpoint(conn: &Connection) -> Result<()> {
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    ensure!(busy == 0, "数据库正被其他程序使用，请关闭后再迁移");
    Ok(())
}
fn copy_file_verified(from: &Path, to: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(from)?.is_file(),
        "迁移不接受链接或特殊文件：{}",
        from.display()
    );
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut source = File::open(from)?;
    let before = source.metadata()?;
    let mut target = OpenOptions::new().write(true).create_new(true).open(to)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut copied = 0_u64;
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        target.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        copied += n as u64;
    }
    target.sync_all()?;
    drop(target);
    let after = source.metadata()?;
    ensure!(
        before.len() == copied
            && before.len() == after.len()
            && before.modified().ok() == after.modified().ok(),
        "复制期间源文件发生变化：{}",
        from.display()
    );
    let mut check = File::open(to)?;
    let mut actual = Sha256::new();
    loop {
        let n = check.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        actual.update(&buffer[..n]);
    }
    ensure!(
        hash.finalize() == actual.finalize(),
        "复制校验失败：{}",
        from.display()
    );
    Ok(())
}
fn copy_data_tree(from: &Path, to: &Path) -> Result<()> {
    for e in WalkDir::new(from).follow_links(false) {
        let e = e?;
        let rel = e.path().strip_prefix(from)?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let name = file_name(e.path());
        if rel.components().count() == 1
            && matches!(
                name.as_str(),
                "videoscan.db-wal" | "videoscan.db-shm" | "bootstrap.json"
            )
        {
            continue;
        }
        ensure!(
            !e.file_type().is_symlink(),
            "迁移目录中含链接，请先移除链接：{}",
            e.path().display()
        );
        let dest = to.join(rel);
        if e.file_type().is_dir() {
            fs::create_dir_all(dest)?;
        } else {
            copy_file_verified(e.path(), &dest)?;
        }
    }
    Ok(())
}
// The old root can be the parent of the default v1 data/ directory: copy only known MVP items.
fn migrate_legacy_root(old: &Path, new: &Path) -> Result<()> {
    let db = old.join("videoscan.db");
    let conn = open_connection(&db)?;
    checkpoint(&conn)?;
    conn.close().map_err(|(_, e)| e)?;
    let stage = new.join(format!(".videoscan-legacy-{}", Uuid::new_v4()));
    fs::create_dir(&stage)?;
    let mut published = Vec::new();
    let result = (|| -> Result<()> {
        copy_file_verified(&db, &stage.join("videoscan.db"))?;
        for folder in ["workspace", "projects", "bin"] {
            let source = old.join(folder);
            if source.is_dir() {
                fs::create_dir_all(stage.join(folder))?;
                copy_data_tree(&source, &stage.join(folder))?;
            }
        }
        let conn = open_connection(&stage.join("videoscan.db"))?;
        rebase_database(&conn, old, new, &stage)?;
        checkpoint(&conn)?;
        conn.close().map_err(|(_, e)| e)?;
        for e in fs::read_dir(&stage)? {
            let e = e?;
            let dest = new.join(e.file_name());
            ensure!(!dest.exists(), "旧库迁移目标已有文件");
            fs::rename(e.path(), &dest)?;
            published.push(dest);
        }
        Ok(())
    })();
    if result.is_err() {
        for p in published {
            let _ = if p.is_dir() {
                fs::remove_dir_all(p)
            } else {
                fs::remove_file(p)
            };
        }
    }
    let _ = fs::remove_dir_all(stage);
    result
}
fn rebase_string(value: &mut String, old: &Path, new: &Path) {
    if value.is_empty() {
        return;
    }
    let original = value.replace('\\', "/");
    let old_display = display_path(old)
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let stripped = original.strip_prefix("//?/").unwrap_or(&original);
    if is_within(Path::new(stripped), old) {
        // Prefix matching uses normalized components; slicing uses UTF-8 byte length of the same root.
        let suffix = stripped
            .get(old_display.len()..)
            .unwrap_or("")
            .trim_start_matches('/');
        *value = display_path(&new.join(suffix));
    }
}
fn rebase_record(r: &mut VideoRecord, old: &Path, new: &Path) {
    rebase_string(&mut r.output_dir, old, new);
    rebase_string(&mut r.cover_path, old, new);
    rebase_string(&mut r.file_path, old, new);
    rebase_string(&mut r.source_folder, old, new);
    let frame = |f: &mut FrameItem| rebase_string(&mut f.path, old, new);
    if let Some(e) = &mut r.extraction {
        rebase_string(&mut e.output_dir, old, new);
        rebase_string(&mut e.cover_path, old, new);
        for f in e.frames.iter_mut().chain(&mut e.rejected_frames) {
            frame(f);
        }
        for p in &mut e.contact_sheets {
            rebase_string(p, old, new);
        }
    }
    for d in &mut r.detail_results {
        for f in &mut d.frames {
            frame(f);
        }
        for p in &mut d.contact_sheets {
            rebase_string(p, old, new);
        }
    }
    for c in &mut r.exported_clips {
        rebase_string(&mut c.path, old, new);
    }
}
fn rebase_json(value: &mut serde_json::Value, old: &Path, new: &Path) {
    match value {
        serde_json::Value::String(s) => rebase_string(s, old, new),
        serde_json::Value::Array(a) => {
            for v in a {
                rebase_json(v, old, new);
            }
        }
        serde_json::Value::Object(m) => {
            for (key, v) in m {
                // Historical prompts/responses must remain the actual text sent or received.
                if !matches!(
                    key.as_str(),
                    "renderedPrompt"
                        | "rendered_prompt"
                        | "renderedSystemPrompt"
                        | "rendered_system_prompt"
                        | "rawResponse"
                        | "raw_response"
                ) {
                    rebase_json(v, old, new);
                }
            }
        }
        _ => {}
    }
}
fn rebase_database(conn: &Connection, old: &Path, new: &Path, physical: &Path) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let mut settings = read_settings(&tx)?;
    rebase_string(&mut settings.workspace_dir, old, new);
    rebase_string(&mut settings.ffmpeg_path, old, new);
    rebase_string(&mut settings.ffprobe_path, old, new);
    settings.storage.data_dir = display_path(new);
    apply_location(&mut settings, new);
    write_settings(&tx, &settings)?;
    for mut r in all_videos(&tx)? {
        rebase_record(&mut r, old, new);
        upsert_video_conn(&tx, &r)?;
    }
    let mut stmt = tx.prepare("SELECT id FROM projects")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for id in ids {
        let mut p = require_project(&tx, &id)?;
        for folder in &mut p.linked_folders {
            rebase_string(folder, old, new);
        }
        write_project(&tx, &p)?;
    }
    tx.commit()?;
    // JSON manifests and report snapshots also contain absolute paths; update the copied files only.
    for entry in WalkDir::new(physical).follow_links(false) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let name = file_name(entry.path());
        if matches!(name.as_str(), "selected.json" | "report.json")
            || (name.starts_with("seg_") && name.ends_with(".json"))
        {
            let mut value: serde_json::Value = serde_json::from_slice(&fs::read(entry.path())?)
                .with_context(|| format!("报告 JSON 无效：{}", entry.path().display()))?;
            rebase_json(&mut value, old, new);
            atomic_write(entry.path(), &serde_json::to_vec_pretty(&value)?)?;
        }
    }
    for r in all_videos(conn)? {
        let mut output = r.output_dir.clone();
        rebase_string(&mut output, new, physical);
        let report = Path::new(&output).join("report.md");
        if is_within(&report, physical) && report.is_file() {
            atomic_write(&report, render_markdown_report(&r).as_bytes())?;
        }
    }
    Ok(())
}
fn managed_output(root: &Path, r: &VideoRecord) -> Result<PathBuf> {
    let path = Path::new(&r.output_dir);
    ensure!(
        !r.output_dir.trim().is_empty() && path.is_absolute(),
        "视频产物目录无效"
    );
    let actual = if path.exists() {
        fs::canonicalize(path)?
    } else {
        // Validate through the closest existing ancestor to catch symlink escapes before creation.
        let mut ancestor = path;
        while !ancestor.exists() {
            ancestor = ancestor.parent().context("产物目录无有效父路径")?;
        }
        let canonical = fs::canonicalize(ancestor)?;
        canonical.join(path.strip_prefix(ancestor)?)
    };
    ensure!(
        is_within(&actual, root) && !same_path(&actual, root),
        "拒绝操作数据目录外的产物：{}",
        path.display()
    );
    let rel = actual.strip_prefix(root)?;
    ensure!(
        !matches!(
            rel.components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                .as_deref(),
            Some("bin" | "backups")
        ),
        "拒绝操作组件或备份目录"
    );
    Ok(actual)
}
pub(super) fn remove_video_artifacts(
    root: &Path,
    r: &VideoRecord,
    all: &[VideoRecord],
) -> Result<()> {
    if !Path::new(&r.output_dir).exists() {
        return Ok(());
    }
    let output = managed_output(root, r)?;
    for other in all {
        let source =
            fs::canonicalize(&other.file_path).unwrap_or_else(|_| PathBuf::from(&other.file_path));
        ensure!(!is_within(&source, &output), "产物目录包含原视频，拒绝删除");
        if other.id != r.id {
            let other_output = fs::canonicalize(&other.output_dir)
                .unwrap_or_else(|_| PathBuf::from(&other.output_dir));
            ensure!(
                !is_within(&other_output, &output) && !is_within(&output, &other_output),
                "产物目录与其他视频共享，拒绝删除"
            );
        }
    }
    // Never follow junctions/symlinks during recursive deletion.
    ensure!(
        !WalkDir::new(&output)
            .follow_links(false)
            .into_iter()
            .any(|e| e.map(|e| e.file_type().is_symlink()).unwrap_or(true)),
        "产物目录中含链接或不可访问文件，拒绝删除"
    );
    fs::remove_dir_all(&output)?;
    Ok(())
}
fn is_jpg(p: &Path) -> bool {
    p.extension()
        .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("jpg"))
}
fn is_sheet(name: &str) -> bool {
    name.starts_with("contact_sheet") || name.starts_with("detail_sheet")
}
fn cleanup_candidate(p: &Path) -> bool {
    // The compatibility proxy is derived from the untouched source and can be rebuilt.
    if file_name(p).eq_ignore_ascii_case("preview_proxy.mp4") {
        return true;
    }
    if !is_jpg(p) {
        return false;
    }
    let name = file_name(p).to_ascii_lowercase();
    if name.starts_with("cover") || is_sheet(&name) {
        return false;
    }
    let Some(parent) = p.parent() else {
        return false;
    };
    let dir = file_name(parent).to_ascii_lowercase();
    if matches!(dir.as_str(), "frames" | "rejected_frames") {
        return true;
    }
    dir.starts_with("seg_")
        && name.starts_with('0')
        && parent
            .parent()
            .is_some_and(|p| file_name(p).eq_ignore_ascii_case("detail_segments"))
}
