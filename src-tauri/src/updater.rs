//! M8 updater backend. No queue, diagnostics, settings persistence, or app-exit ownership.
//!
//! The caller pauses **all** running queue tasks (waiting at most 3s), then calls
//! `prepare_install(...).await?.spawn_installer(silent)?`, and only then exits the app.
//! Receipts are intentionally process-local: an editable JSON file beside an EXE is
//! not proof that this updater downloaded it. After restarting, download again to
//! obtain a new receipt; a file merely placed in `updates` is never installable.
use crate::store::AppStore;
use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::StreamExt;
use reqwest::{header, redirect::Policy, Client, Response, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const DEFAULT_REPO: &str = "videoscan/videoscan";
const MAX_REDIRECTS: usize = 8;
const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_INSTALLER_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(45);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const PROGRESS_BYTES: u64 = 256 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdaterSettings {
    pub auto_check_on_startup: bool,
    pub mirror_mode: String,
    pub repo: String,
    pub custom_manifest_url: String,
    pub silent_install: bool,
}
impl Default for UpdaterSettings {
    fn default() -> Self {
        Self {
            auto_check_on_startup: true,
            mirror_mode: "gh-proxy".into(),
            repo: DEFAULT_REPO.into(),
            custom_manifest_url: String::new(),
            silent_install: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    /// "ok" | "not_configured" — the latter means the placeholder repo was
    /// silently skipped so startup checks never pollute the error log.
    pub status: String,
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub pub_date: Option<String>,
    pub release_notes: String,
    pub download_url: String,
    pub mirror_url: String,
    pub sha256: Option<String>,
    pub size_bytes: Option<u64>,
    pub downloaded_path: Option<String>,
}
impl UpdateCheckResult {
    fn not_configured(current_version: &str) -> Self {
        Self {
            status: "not_configured".into(),
            current_version: current_version.into(),
            latest_version: String::new(),
            has_update: false,
            pub_date: None,
            release_notes: String::new(),
            download_url: String::new(),
            mirror_url: String::new(),
            sha256: None,
            size_bytes: None,
            downloaded_path: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDownloadProgress {
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub speed_bps: f64,
    pub message: String,
}

pub type UpdaterErrorCallback = Arc<dyn Fn(String) + Send + Sync>;
pub type UpdaterProgressCallback = Arc<dyn Fn(UpdateDownloadProgress) + Send + Sync>;

pub struct UpdaterManager {
    store: Arc<AppStore>,
    app: Option<AppHandle>,
    operation: tokio::sync::Mutex<()>,
    active_download: Mutex<Option<CancellationToken>>,
    receipts: Mutex<HashMap<PathBuf, DownloadReceipt>>,
    on_error: Mutex<Option<UpdaterErrorCallback>>,
    on_progress: Mutex<Option<UpdaterProgressCallback>>,
}

#[derive(Debug, Clone)]
struct DownloadReceipt {
    path: PathBuf,
    version: String,
    origin_url: String,
    kind: InstallerKind,
    computed_sha256: String,
    expected_sha256: Option<String>,
    size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallerKind {
    Exe,
    Msi,
}
impl InstallerKind {
    fn extension(self) -> &'static str {
        match self {
            Self::Exe => "exe",
            Self::Msi => "msi",
        }
    }
    fn from_url(url: &str) -> Result<Self> {
        let origin = unwrap_mirror(url)?;
        let path = validate_update_url(&origin)?.path().to_ascii_lowercase();
        if path.ends_with(".exe") {
            Ok(Self::Exe)
        } else if path.ends_with(".msi") {
            Ok(Self::Msi)
        } else {
            bail!("更新清单必须提供 Windows .exe 或 .msi 安装包 URL")
        }
    }
}

impl UpdaterManager {
    pub fn new(store: Arc<AppStore>, app: Option<AppHandle>) -> Arc<Self> {
        Arc::new(Self {
            store,
            app,
            operation: tokio::sync::Mutex::new(()),
            active_download: Mutex::new(None),
            receipts: Mutex::new(HashMap::new()),
            on_error: Mutex::new(None),
            on_progress: Mutex::new(None),
        })
    }

    /// The diagnostics owner can inject its sanitizing recorder without a module dependency.
    pub fn set_error_callback(&self, callback: Option<UpdaterErrorCallback>) {
        *self.on_error.lock().unwrap_or_else(|e| e.into_inner()) = callback;
    }

    /// Optional headless/test observer; normal UI progress uses `app-update-progress`.
    pub fn set_progress_callback(&self, callback: Option<UpdaterProgressCallback>) {
        *self.on_progress.lock().unwrap_or_else(|e| e.into_inner()) = callback;
    }

    pub async fn check(
        &self,
        mirror_mode: Option<String>,
        custom_url: Option<String>,
    ) -> Result<UpdateCheckResult> {
        let result = self.check_inner(mirror_mode, custom_url).await;
        if let Err(error) = &result {
            self.report_error(error);
        }
        result
    }

    async fn check_inner(
        &self,
        mirror_mode: Option<String>,
        custom_url: Option<String>,
    ) -> Result<UpdateCheckResult> {
        let _operation = self.operation.lock().await;
        let settings = self.store.load_settings().updater;
        let mode = mirror_mode.as_deref().unwrap_or(&settings.mirror_mode);
        validate_mirror_mode(mode)?;
        validate_repo(&settings.repo)?;
        let saved_custom = if mode == "custom" {
            settings.custom_manifest_url.as_str()
        } else {
            ""
        };
        let custom = custom_url.as_deref().unwrap_or(saved_custom);
        let source = if custom.is_empty() {
            ensure!(
                mode != "custom",
                "自定义更新源模式必须填写完整的 manifest URL"
            );
            if settings.repo == DEFAULT_REPO {
                // Placeholder repo: a silent skip, never an error written to the
                // diagnostic error log. The settings page shows a gentle hint.
                return Ok(UpdateCheckResult::not_configured(env!("CARGO_PKG_VERSION")));
            }
            format!(
                "https://api.github.com/repos/{}/releases/latest",
                settings.repo
            )
        } else {
            validate_update_url(custom).context("自定义更新清单 URL 无效")?;
            custom.to_owned()
        };
        // Release API requests stay direct: public download proxies generally do not
        // implement api.github.com. GitHub release/raw manifests and assets are mirrored.
        let request_url = mirror_url(&source, mode)?;
        let payload = tokio::time::timeout(MANIFEST_TIMEOUT, fetch_manifest(&request_url))
            .await
            .context("检查更新超时（45 秒），请检查网络或切换更新源")??;
        let release = parse_release(&payload)?;
        let current = parse_version(env!("CARGO_PKG_VERSION"))?;
        let latest = parse_version(&release.version)?;
        let actual_url = mirror_url(&release.url, mode)?;
        let kind = InstallerKind::from_url(&actual_url)?;
        let expected = normalize_sha256(release.sha256.as_deref())?;
        let area = UpdateArea::open(&self.store.data_dir())?;
        let cached = self
            .validated_cache(&area, &latest, kind, &release.url, expected.as_deref())
            .await?;
        Ok(UpdateCheckResult {
            status: "ok".into(),
            current_version: current.to_string(),
            latest_version: latest.to_string(),
            has_update: latest.cmp_precedence(&current).is_gt(),
            pub_date: release.pub_date,
            release_notes: release.notes,
            download_url: release.url,
            mirror_url: actual_url,
            sha256: expected,
            size_bytes: release.size_bytes,
            downloaded_path: cached.map(|p| p.to_string_lossy().into_owned()),
        })
    }

    pub async fn download(
        &self,
        download_url: String,
        version: String,
        expected_sha256: Option<String>,
    ) -> Result<String> {
        let result = self
            .download_inner(download_url, version, expected_sha256)
            .await;
        if let Err(error) = &result {
            self.emit_progress(progress(
                "error",
                0,
                0,
                Instant::now(),
                format!("{error:#}"),
            ));
            self.report_error(error);
        }
        result
    }

    pub fn cancel_download(&self) -> bool {
        let active = self
            .active_download
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(token) = active.as_ref() {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// Only for global data-directory migration; do not gate unrelated video operations.
    pub fn has_active(&self) -> bool {
        self.operation.try_lock().is_err()
            || self
                .active_download
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
    }

    pub async fn prepare_install(&self, installer_path: &str) -> Result<VerifiedInstaller> {
        let result = self.prepare_install_inner(installer_path).await;
        if let Err(error) = &result {
            self.report_error(error);
        }
        result
    }

    fn report_error(&self, error: &anyhow::Error) {
        let callback = self
            .on_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(callback) = callback {
            callback(format!("软件更新: {error:#}"));
        }
    }

    fn emit_progress(&self, event: UpdateDownloadProgress) {
        if let Some(app) = &self.app {
            let _ = app.emit("app-update-progress", &event);
        }
        let callback = self
            .on_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(callback) = callback {
            callback(event);
        }
    }

    async fn download_inner(
        &self,
        url: String,
        version: String,
        expected: Option<String>,
    ) -> Result<String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| anyhow!("更新操作正在进行，请等待完成或取消当前下载"))?;
        validate_update_url(&url)?;
        let origin = unwrap_mirror(&url)?;
        let version = parse_version(&version)?;
        let kind = InstallerKind::from_url(&url)?;
        let expected = normalize_sha256(expected.as_deref())?;
        let data_dir = self.store.data_dir();
        let area = UpdateArea::open(&data_dir)?;
        let final_path = area.path(&safe_filename(&version, kind))?;
        let cancel = CancellationToken::new();
        *self
            .active_download
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
        let _active = ActiveDownload(&self.active_download);
        let start = Instant::now();
        match self
            .validated_cache(&area, &version, kind, &origin, expected.as_deref())
            .await
        {
            Ok(Some(path)) => {
                ensure!(!cancel.is_cancelled(), "更新下载已取消");
                let size = fs::metadata(&path)?.len();
                self.emit_progress(progress(
                    "ready",
                    size,
                    size,
                    start,
                    "本地下载缓存已重新通过 SHA-256 与 receipt 校验".into(),
                ));
                return Ok(path.to_string_lossy().into_owned());
            }
            Ok(None) => {}
            Err(error) => {
                // A corrupted cache is not a download success. Invalidate it, log
                // the incident and fetch fresh bytes instead of trusting its name.
                self.report_error(&error);
            }
        }
        ensure!(!cancel.is_cancelled(), "更新下载已取消");
        let mut candidate = TemporaryDownload::create(&area)?;
        self.emit_progress(progress(
            "downloading",
            0,
            0,
            start,
            "正在连接更新源…".into(),
        ));
        let work = async {
            let (hash, size) = self
                .stream_candidate(&mut candidate, &url, expected.as_deref(), &cancel, start)
                .await?;
            candidate.close().await;
            ensure!(!cancel.is_cancelled(), "更新下载已取消");
            ensure!(
                self.store.data_dir() == data_dir,
                "下载期间数据目录发生变化，请重新下载"
            );
            area.revalidate()?;
            self.receipts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&final_path);
            // Only a verified candidate can replace an old controlled leaf file.
            // Symlinks, reparse points and directories are rejected, not followed.
            area.remove_existing(&final_path)?;
            let temporary = candidate.path.as_ref().context("更新临时文件已关闭")?;
            fs::rename(temporary, &final_path).context("原子发布已验证的更新安装包失败")?;
            candidate.path = Some(final_path.clone()); // rollback publication on any subsequent error
            let file = area.open_file(&final_path)?;
            let (_file, final_hash, final_size) = hash_owned(file, cancel.clone()).await?;
            ensure!(
                hash == final_hash && size == final_size,
                "安全校验失败：安装包发布期间内容发生变化"
            );
            let receipt = DownloadReceipt {
                path: final_path.clone(),
                version: version.to_string(),
                origin_url: origin,
                kind,
                computed_sha256: hash,
                expected_sha256: expected,
                size_bytes: size,
            };
            verify_receipt(&receipt, &final_hash, final_size)?;
            ensure!(!cancel.is_cancelled(), "更新下载已取消");
            ensure!(
                self.store.data_dir() == data_dir,
                "下载期间数据目录发生变化，请重新下载"
            );
            self.receipts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(final_path.clone(), receipt);
            candidate.path = None;
            self.emit_progress(progress(
                "ready",
                size,
                size,
                start,
                "更新安装包已通过 SHA-256 校验；可暂停队列后启动安装".into(),
            ));
            Ok(final_path.to_string_lossy().into_owned())
        };
        let result = match tokio::time::timeout(DOWNLOAD_TIMEOUT, work).await {
            Ok(result) => result,
            Err(_) => Err(anyhow!("下载更新超时（30 分钟），未发布未验证的文件")),
        };
        if let Err(error) = result {
            if let Err(cleanup) = candidate.cleanup().await {
                return Err(anyhow!("{error:#}; {cleanup:#}"));
            }
            return Err(error);
        }
        result
    }

    async fn stream_candidate(
        &self,
        candidate: &mut TemporaryDownload,
        url: &str,
        expected: Option<&str>,
        cancel: &CancellationToken,
        start: Instant,
    ) -> Result<(String, u64)> {
        let response = get_response(&http_client()?, url, cancel).await?;
        let total = response.content_length().unwrap_or(0);
        ensure!(total <= MAX_INSTALLER_BYTES, "安装包超过 4 GiB 安全上限");
        self.emit_progress(progress(
            "downloading",
            0,
            total,
            start,
            "正在下载安装包…".into(),
        ));
        let mut stream = response.bytes_stream();
        let file = candidate.file.as_mut().context("更新临时文件未打开")?;
        let mut downloaded = 0u64;
        let mut stream_hash = Sha256::new();
        let mut last_bytes = 0u64;
        let mut last_emit = Instant::now();
        loop {
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => bail!("更新下载已取消"),
                next = tokio::time::timeout(READ_TIMEOUT, stream.next()) => next.context("更新下载读取超时（30 秒无数据）")?,
            };
            let Some(chunk) = next else {
                break;
            };
            let chunk = chunk.context("安装包下载连接中断")?;
            ensure!(!cancel.is_cancelled(), "更新下载已取消");
            downloaded = downloaded
                .checked_add(chunk.len() as u64)
                .context("安装包长度溢出")?;
            ensure!(
                downloaded <= MAX_INSTALLER_BYTES,
                "安装包超过 4 GiB 安全上限"
            );
            ensure!(total == 0 || downloaded <= total, "安装包响应超过声明长度");
            file.write_all(&chunk)
                .await
                .context("写入更新临时文件失败，请检查磁盘空间")?;
            stream_hash.update(&chunk);
            // At most 5 ordinary updates/sec, after >=256 KiB; a slow stream gets
            // a heartbeat after 1s. Stage transitions and final state are immediate.
            if (downloaded - last_bytes >= PROGRESS_BYTES
                && last_emit.elapsed() >= PROGRESS_INTERVAL)
                || last_emit.elapsed() >= Duration::from_secs(1)
            {
                self.emit_progress(progress(
                    "downloading",
                    downloaded,
                    total,
                    start,
                    "正在下载安装包…".into(),
                ));
                last_bytes = downloaded;
                last_emit = Instant::now();
            }
        }
        ensure!(downloaded > 0, "更新源返回空安装包");
        ensure!(
            total == 0 || total == downloaded,
            "安装包下载不完整：实际字节数与 Content-Length 不符"
        );
        ensure!(!cancel.is_cancelled(), "更新下载已取消");
        self.emit_progress(progress(
            "verifying",
            downloaded,
            total,
            start,
            "下载完成，正在校验磁盘文件 SHA-256…".into(),
        ));
        file.flush().await.context("刷新更新临时文件失败")?;
        file.sync_all().await.context("更新临时文件写盘失败")?;
        file.seek(SeekFrom::Start(0)).await?;
        let mut disk_hash = Sha256::new();
        let mut disk_size = 0u64;
        let mut buffer = vec![0u8; PROGRESS_BYTES as usize];
        loop {
            let n = tokio::select! {
                biased;
                _ = cancel.cancelled() => bail!("更新下载已取消"),
                read = tokio::time::timeout(READ_TIMEOUT, file.read(&mut buffer)) =>
                    read.context("读取临时安装包校验超时")?.context("读取临时安装包校验失败")?,
            };
            if n == 0 {
                break;
            }
            disk_size += n as u64;
            ensure!(disk_size <= MAX_INSTALLER_BYTES, "临时安装包大小异常");
            disk_hash.update(&buffer[..n]);
        }
        let hash = format!("{:x}", disk_hash.finalize());
        ensure!(
            disk_size == downloaded && hash == format!("{:x}", stream_hash.finalize()),
            "安全校验失败：磁盘临时文件与网络下载字节不一致"
        );
        if let Some(expected) = expected {
            ensure!(hash == expected, "安全校验失败：更新包 SHA-256 不匹配（期望 {expected}，实际 {hash}）；禁止发布或安装");
        }
        Ok((hash, downloaded))
    }

    async fn validated_cache(
        &self,
        area: &UpdateArea,
        version: &Version,
        kind: InstallerKind,
        source_url: &str,
        expected: Option<&str>,
    ) -> Result<Option<PathBuf>> {
        let path = area.path(&safe_filename(version, kind))?;
        let receipt = self
            .receipts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&path)
            .cloned();
        let Some(mut receipt) = receipt else {
            return Ok(None);
        };
        let result = async {
            ensure!(
                receipt.version == version.to_string()
                    && receipt.kind == kind
                    && receipt.origin_url == unwrap_mirror(source_url)?,
                "本地安装包 receipt 与当前更新源或版本不符"
            );
            let cancel = self
                .active_download
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_default();
            let file = area.open_file(&path)?;
            let (_file, hash, size) = hash_owned(file, cancel).await?;
            verify_receipt(&receipt, &hash, size)?;
            if let Some(expected) = expected {
                ensure!(
                    hash == expected,
                    "本地缓存 SHA-256 与当前清单不一致，不能复用，请重新下载"
                );
                receipt.expected_sha256 = Some(expected.to_owned());
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            self.receipts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&path);
            return Err(error);
        }
        self.receipts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.clone(), receipt);
        Ok(Some(path))
    }

    async fn prepare_install_inner(&self, installer_path: &str) -> Result<VerifiedInstaller> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| anyhow!("更新操作尚未结束，不能启动安装"))?;
        let area = UpdateArea::open(&self.store.data_dir())?;
        let path = PathBuf::from(installer_path);
        area.assert_path(&path)?;
        let receipt = self.receipts.lock().unwrap_or_else(|e| e.into_inner()).get(&path).cloned()
            .context("安装包没有由本进程成功下载签发的 receipt；拒绝执行放入目录的任意文件，请重新下载更新")?;
        let verification = async {
            let file = area.open_file(&path)?;
            let (file, hash, size) = hash_owned(file, CancellationToken::new()).await?;
            verify_receipt(&receipt, &hash, size)?;
            Ok(file)
        }
        .await;
        let file = match verification {
            Ok(file) => file,
            Err(error) => {
                self.receipts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&path);
                return Err(error);
            }
        };
        Ok(VerifiedInstaller {
            receipt,
            file,
            area,
            launched: AtomicBool::new(false),
        })
    }
}

/// Validate the *raw authority* as well as the parsed URL: URL parsers normalize
/// 127.1, 2130706433 and 0x7f000001 to 127.0.0.1, which must not widen the HTTP exception.
pub fn validate_update_url(raw: &str) -> Result<Url> {
    ensure!(
        !raw.is_empty() && raw.len() <= 16 * 1024,
        "更新 URL 为空或过长"
    );
    ensure!(
        raw == raw.trim() && !raw.chars().any(|c| c.is_control() || c.is_whitespace()),
        "更新 URL 不允许空白或控制字符"
    );
    ensure!(!raw.contains('\\'), "更新 URL 不允许反斜杠");
    let (_, remainder) = raw
        .split_once("://")
        .context("更新 URL 必须是完整的 HTTPS URL")?;
    let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
    ensure!(
        !authority.is_empty(),
        "更新 URL 必须包含明确的主机 authority"
    );
    ensure!(!authority.contains('@'), "更新 URL 禁止用户名或密码");
    let url = Url::parse(raw).context("无法解析更新 URL")?;
    ensure!(
        url.host().is_some() && !url.cannot_be_a_base(),
        "更新 URL 缺少主机"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "更新 URL 禁止用户名或密码"
    );
    ensure!(url.fragment().is_none(), "更新 URL 不允许 fragment");
    match url.scheme() {
        "https" => {}
        "http" => {
            let host = if authority.starts_with('[') {
                let end = authority.find(']').context("无效的 IPv6 主机")?;
                &authority[..=end]
            } else {
                authority.split(':').next().unwrap_or_default()
            };
            ensure!(
                host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") || host == "[::1]",
                "更新源仅允许 HTTPS；HTTP 仅限精确的 127.0.0.1、localhost 或 [::1]"
            );
        }
        _ => bail!("更新源仅允许 HTTPS（精确本机 loopback 可用 HTTP）"),
    }
    Ok(url)
}

pub fn validate_repo(repo: &str) -> Result<()> {
    let (owner, name) = repo
        .split_once('/')
        .context("更新仓库须为 owner/repo，不能填写 URL")?;
    ensure!(
        !owner.is_empty() && owner.len() <= 39 && !name.is_empty() && name.len() <= 100,
        "更新仓库 owner/repo 长度无效"
    );
    ensure!(
        owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !owner.starts_with('-')
            && !owner.ends_with('-')
            && !owner.contains("--"),
        "GitHub owner 仅允许字母、数字及非连续的中间连字符"
    );
    ensure!(
        name != "."
            && name != ".."
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "GitHub repo 仅允许字母、数字、点、下划线及连字符，且必须恰好为 owner/repo"
    );
    Ok(())
}

fn validate_mirror_mode(mode: &str) -> Result<()> {
    ensure!(
        matches!(
            mode,
            "official"
                | "gh-proxy"
                | "ghproxy"
                | "gh-proxy.com"
                | "ghproxy-net"
                | "ghproxy.net"
                | "custom"
        ),
        "不支持的更新镜像模式: {mode}"
    );
    Ok(())
}
fn is_proxy_host(host: &str) -> bool {
    matches!(host, "gh-proxy.com" | "ghproxy.net" | "ghproxy.com")
}
fn unwrap_mirror(raw: &str) -> Result<String> {
    let mut value = raw.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let url = validate_update_url(&value)?;
        if !url.host_str().is_some_and(is_proxy_host) {
            return Ok(url.to_string());
        }
        ensure!(
            url.scheme() == "https" && url.port_or_known_default() == Some(443),
            "内置更新镜像必须使用标准 HTTPS 端口"
        );
        let mut inner = url
            .path()
            .strip_prefix('/')
            .unwrap_or(url.path())
            .to_owned();
        if let Some(query) = url.query() {
            inner.push('?');
            inner.push_str(query);
        }
        ensure!(
            inner.starts_with("https://") || inner.starts_with("http://"),
            "更新镜像 URL 缺少完整的上游 URL"
        );
        value = inner;
    }
    bail!("更新镜像 URL 嵌套过多")
}

/// Switching mirrors unwraps an existing known wrapper first; custom CDN URLs are
/// preserved, never prefixed with a GitHub proxy. Every embedded URL is validated.
pub fn mirror_url(raw: &str, mode: &str) -> Result<String> {
    validate_mirror_mode(mode)?;
    let origin = unwrap_mirror(raw)?;
    let url = validate_update_url(&origin)?;
    if mode == "custom" {
        // Preserve an explicitly configured wrapper, but collapse any old nested
        // wrappers to one. Plain custom CDN URLs always remain untouched.
        let configured = validate_update_url(raw)?;
        if let Some(host) = configured.host_str().filter(|host| is_proxy_host(host)) {
            return Ok(format!("https://{host}/{origin}"));
        }
        return Ok(origin);
    }
    let github_download = matches!(
        url.host_str(),
        Some("github.com" | "raw.githubusercontent.com")
    );
    let base = match mode {
        "gh-proxy" | "ghproxy" | "gh-proxy.com" => Some("https://gh-proxy.com/"),
        "ghproxy-net" | "ghproxy.net" => Some("https://ghproxy.net/"),
        _ => None,
    };
    if github_download {
        if let Some(base) = base {
            return Ok(format!("{base}{origin}"));
        }
    }
    Ok(origin)
}

pub fn parse_version(raw: &str) -> Result<Version> {
    ensure!(
        raw.len() <= 128 && raw == raw.trim(),
        "更新版本号为空、过长或含空白"
    );
    Version::parse(raw.strip_prefix('v').unwrap_or(raw))
        .context("更新版本号不是有效的 SemVer（须为 major.minor.patch）")
}
fn safe_filename(version: &Version, kind: InstallerKind) -> String {
    let safe = version.to_string().replace('+', "_");
    format!("VideoScan_{safe}_setup.{}", kind.extension())
}
fn normalize_sha256(value: Option<&str>) -> Result<Option<String>> {
    value
        .map(|sha| {
            ensure!(
                sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "更新清单的 SHA-256 必须为 64 位十六进制，禁止忽略无效校验值"
            );
            Ok(sha.to_ascii_lowercase())
        })
        .transpose()
}

#[derive(Debug)]
struct Release {
    version: String,
    pub_date: Option<String>,
    notes: String,
    url: String,
    sha256: Option<String>,
    size_bytes: Option<u64>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StandardManifest {
    version: String,
    pub_date: Option<String>,
    #[serde(default)]
    notes: String,
    windows_x64: ManifestAsset,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestAsset {
    url: String,
    sha256: Option<String>,
    size_bytes: Option<u64>,
}
#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    body: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    assets: Vec<GithubAsset>,
}
#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
    digest: Option<String>,
    sha256: Option<String>,
}

fn parse_release(bytes: &[u8]) -> Result<Release> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).context("更新源未返回有效的 JSON 清单")?;
    let mut release = if value.get("tag_name").is_some() {
        let github: GithubRelease =
            serde_json::from_value(value).context("GitHub Releases API 响应结构不完整")?;
        ensure!(!github.draft, "此 GitHub Release 仍为草稿，尚未发布");
        let mut assets: Vec<_> = github
            .assets
            .into_iter()
            .filter_map(|asset| github_asset_rank(&asset.name).map(|rank| (rank, asset)))
            .collect();
        assets.sort_by(|(a_rank, a), (b_rank, b)| {
            b_rank.cmp(a_rank).then_with(|| a.name.cmp(&b.name))
        });
        let (_, asset) = assets
            .into_iter()
            .next()
            .context("GitHub Release 尚未提供 Windows x64 *-setup.exe 或 .msi 安装包")?;
        let sha = match (asset.sha256, asset.digest) {
            (Some(sha), _) => Some(sha),
            (None, Some(digest)) if digest.starts_with("sha256:") => Some(digest[7..].to_owned()),
            _ => None,
        };
        Release {
            version: github.tag_name,
            pub_date: github.published_at,
            notes: github.body.unwrap_or_default(),
            url: asset.browser_download_url,
            sha256: sha,
            size_bytes: asset.size,
        }
    } else {
        let manifest: StandardManifest =
            serde_json::from_value(value).context("标准更新清单缺少 version 或 windowsX64.url")?;
        Release {
            version: manifest.version,
            pub_date: manifest.pub_date,
            notes: manifest.notes,
            url: manifest.windows_x64.url,
            sha256: manifest.windows_x64.sha256,
            size_bytes: manifest.windows_x64.size_bytes,
        }
    };
    release.version = parse_version(&release.version)?.to_string();
    release.url = validate_update_url(&release.url)
        .context("更新清单的安装包 URL 不安全")?
        .to_string();
    InstallerKind::from_url(&release.url)?;
    release.sha256 = normalize_sha256(release.sha256.as_deref())?;
    if let Some(size) = release.size_bytes {
        ensure!(
            size > 0 && size <= MAX_INSTALLER_BYTES,
            "更新清单中的安装包大小无效或超过 4 GiB"
        );
    }
    Ok(release)
}
fn github_asset_rank(name: &str) -> Option<(u8, u8)> {
    let name = name.to_ascii_lowercase();
    if name.contains("arm")
        || name.contains("aarch64")
        || name.contains("ia32")
        || name.contains("i686")
        || name.contains("win32")
        || (name.contains("x86") && !name.contains("x86_64"))
    {
        return None;
    }
    let exe = name.ends_with("-setup.exe") || name.ends_with("_setup.exe");
    if !exe && !name.ends_with(".msi") {
        return None;
    }
    let x64 = name.contains("x64")
        || name.contains("amd64")
        || name.contains("x86_64")
        || name.contains("win64");
    Some((u8::from(x64), u8::from(exe)))
}

fn http_client() -> Result<Client> {
    Client::builder()
        .redirect(Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(DOWNLOAD_TIMEOUT)
        .user_agent(concat!("VideoScan-Updater/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("无法创建安全更新 HTTP 客户端")
}

fn redirect_url(current: &Url, location: &str) -> Result<Url> {
    ensure!(
        location == location.trim()
            && !location
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            && !location.contains('\\'),
        "更新源重定向包含非法字符"
    );
    // Validate before `join`, which otherwise canonicalizes numeric host aliases.
    if Url::parse(location).is_ok() {
        validate_update_url(location)?;
    } else if location.starts_with("//") {
        validate_update_url(&format!("{}:{location}", current.scheme()))?;
    }
    let next = current.join(location).context("更新源重定向 URL 无效")?;
    validate_update_url(next.as_str()).context("拒绝不安全的更新源重定向")
}

async fn get_response(client: &Client, raw: &str, cancel: &CancellationToken) -> Result<Response> {
    let mut url = validate_update_url(raw)?;
    // Also validate the origin embedded inside any known proxy URL.
    unwrap_mirror(raw)?;
    for hop in 0..=MAX_REDIRECTS {
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("更新下载已取消"),
            response = tokio::time::timeout(READ_TIMEOUT, client.get(url.clone())
                .header(header::ACCEPT, "application/json, application/octet-stream;q=0.9, */*;q=0.8")
                .send()) => response.context("连接更新源或等待响应超时（30 秒）")?
                    .context("请求更新源失败")?,
        };
        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            ensure!(hop < MAX_REDIRECTS, "更新源重定向次数超过安全上限（8 次）");
            let location = response
                .headers()
                .get(header::LOCATION)
                .context("更新源重定向缺少 Location")?
                .to_str()
                .context("重定向 Location 编码无效")?;
            url = redirect_url(&url, location)?;
            unwrap_mirror(url.as_str())?;
            continue;
        }
        match status.as_u16() {
            200 => return Ok(response),
            404 => bail!("更新源返回 HTTP 404：尚未发布 Release/manifest 或地址不存在；这不代表已是最新版本"),
            401 | 403 => bail!("更新源返回 HTTP {status}：仓库未公开、无访问权限或 GitHub API 额度已耗尽，请切换源后重试"),
            429 => bail!("更新源返回 HTTP 429：请求过于频繁，请稍后重试"),
            _ => bail!("更新源返回 HTTP {status}，未获得完整的更新文件"),
        }
    }
    bail!("更新源重定向异常")
}
async fn fetch_manifest(url: &str) -> Result<Vec<u8>> {
    let response = get_response(&http_client()?, url, &CancellationToken::new()).await?;
    if let Some(length) = response.content_length() {
        ensure!(
            length <= MAX_MANIFEST_BYTES as u64,
            "更新清单超过 2 MiB 安全上限"
        );
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = tokio::time::timeout(READ_TIMEOUT, stream.next())
        .await
        .context("读取更新清单超时（30 秒）")?
    {
        let chunk = chunk.context("更新清单响应中断")?;
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= MAX_MANIFEST_BYTES,
            "更新清单超过 2 MiB 安全上限"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn progress(
    stage: &str,
    downloaded: u64,
    total: u64,
    start: Instant,
    message: String,
) -> UpdateDownloadProgress {
    UpdateDownloadProgress {
        stage: stage.into(),
        downloaded_bytes: downloaded,
        total_bytes: total,
        percent: if matches!(stage, "ready" | "verifying" | "installing") {
            100.0
        } else if total > 0 {
            ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        },
        speed_bps: downloaded as f64 / start.elapsed().as_secs_f64().max(0.001),
        message,
    }
}

/// Holding directory handles without FILE_SHARE_DELETE prevents a Windows rename
/// of the checked data/updates directory chain while a download/install is in flight.
#[derive(Debug)]
struct UpdateArea {
    root: PathBuf,
    _anchors: Vec<File>,
}
impl UpdateArea {
    fn open(data_dir: &Path) -> Result<Self> {
        let mut anchors = lock_directory_chain(data_dir)?;
        let data_dir = fs::canonicalize(data_dir).context("无法确认更新数据目录")?;
        let root = data_dir.join("updates");
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).context("无法创建受控 updates 目录"),
        }
        let meta = fs::symlink_metadata(&root).context("无法检查 updates 目录")?;
        ensure!(
            meta.is_dir() && !is_reparse(&meta),
            "updates 目录不能是符号链接或 Windows reparse/junction"
        );
        anchors.push(open_directory_anchor(&root)?);
        let canonical = fs::canonicalize(&root)?;
        ensure!(
            canonical.parent() == Some(data_dir.as_path()),
            "updates 目录逃逸数据目录"
        );
        let area = Self {
            root: canonical,
            _anchors: anchors,
        };
        area.revalidate()?;
        Ok(area)
    }
    fn revalidate(&self) -> Result<()> {
        validate_directory_chain(&self.root)?;
        ensure!(
            fs::canonicalize(&self.root)? == self.root,
            "updates 目录在操作期间发生变化"
        );
        Ok(())
    }
    fn path(&self, name: &str) -> Result<PathBuf> {
        let mut components = Path::new(name).components();
        ensure!(
            matches!(components.next(), Some(Component::Normal(_)))
                && components.next().is_none()
                && name.is_ascii()
                && !name.contains(['/', '\\', ':']),
            "安装包文件名不安全"
        );
        Ok(self.root.join(name))
    }
    fn assert_path(&self, path: &Path) -> Result<()> {
        ensure!(
            path.is_absolute()
                && path.parent() == Some(self.root.as_path())
                && !path
                    .components()
                    .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
            "拒绝 updates 目录以外或非直接子文件的安装包路径"
        );
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("安装包文件名无效")?;
        ensure!(self.path(name)? == path, "安装包路径不是受控文件");
        Ok(())
    }
    fn open_file(&self, path: &Path) -> Result<File> {
        self.revalidate()?;
        self.assert_path(path)?;
        let before = fs::symlink_metadata(path).context("安装包不存在或不可读")?;
        ensure!(
            before.is_file() && !is_reparse(&before),
            "安装包不能是符号链接、reparse 或目录"
        );
        let mut options = OpenOptions::new();
        options.read(true);
        secure_file_options(&mut options, false);
        let file = options
            .open(path)
            .context("无法锁定安装包，可能正在被其他程序修改")?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && !is_reparse(&meta),
            "安装包句柄指向非法文件"
        );
        ensure_single_link(&file)?;
        ensure!(
            fs::canonicalize(path)? == path,
            "安装包通过链接逃逸 updates 目录"
        );
        self.revalidate()?;
        Ok(file)
    }
    fn remove_existing(&self, path: &Path) -> Result<()> {
        self.revalidate()?;
        self.assert_path(path)?;
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                ensure!(
                    meta.is_file() && !is_reparse(&meta),
                    "拒绝覆盖符号链接/reparse/目录形式的安装包缓存"
                );
                fs::remove_file(path).context("无法替换旧安装包缓存")?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("无法检查旧安装包缓存"),
        }
        Ok(())
    }
}
fn is_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}
fn validate_directory_chain(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "更新数据目录必须是绝对路径");
    ensure!(
        !path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "更新数据目录不能包含相对跳转"
    );
    for ancestor in path.ancestors() {
        let meta = fs::symlink_metadata(ancestor)
            .with_context(|| format!("无法检查更新目录 {}", ancestor.display()))?;
        ensure!(
            meta.is_dir() && !is_reparse(&meta),
            "更新目录链包含符号链接或 reparse/junction: {}",
            ancestor.display()
        );
    }
    Ok(())
}
fn lock_directory_chain(path: &Path) -> Result<Vec<File>> {
    validate_directory_chain(path)?;
    let ancestors: Vec<_> = path.ancestors().collect();
    let mut anchors = Vec::new();
    for ancestor in ancestors.into_iter().rev() {
        anchors.push(open_directory_anchor(ancestor)?);
    }
    validate_directory_chain(path)?;
    Ok(anchors)
}
fn open_directory_anchor(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_READ_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS | OPEN_REPARSE_POINT.
        options
            .access_mode(0x80)
            .share_mode(0x1)
            .custom_flags(0x02000000 | 0x00200000);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x20000); // O_NOFOLLOW
    }
    let file = options
        .open(path)
        .with_context(|| format!("无法锁定更新目录 {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_dir() && !is_reparse(&meta),
        "更新目录在检查期间被替换为链接"
    );
    Ok(file)
}
fn secure_file_options(options: &mut OpenOptions, temporary: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options
            .custom_flags(0x00200000)
            .share_mode(if temporary { 0 } else { 0x1 });
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x20000); // O_NOFOLLOW
    }
    let _ = (options, temporary);
}
fn ensure_single_link(file: &File) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(file.metadata()?.nlink() == 1, "拒绝硬链接形式的安装包");
    }
    #[cfg(windows)]
    {
        use std::{ffi::c_void, os::windows::io::AsRawHandle};
        #[repr(C)]
        struct FileInfo {
            attributes: u32,
            creation: [u32; 2],
            access: [u32; 2],
            write: [u32; 2],
            volume: u32,
            size_high: u32,
            size_low: u32,
            links: u32,
            index_high: u32,
            index_low: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetFileInformationByHandle(handle: *mut c_void, info: *mut FileInfo) -> i32;
        }
        let mut info = std::mem::MaybeUninit::<FileInfo>::uninit();
        // SAFETY: live owned handle and correctly sized Windows BY_HANDLE_FILE_INFORMATION.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
        ensure!(
            ok != 0,
            "无法检查安装包硬链接信息: {}",
            std::io::Error::last_os_error()
        );
        ensure!(
            unsafe { info.assume_init() }.links == 1,
            "拒绝硬链接形式的安装包"
        );
    }
    let _ = file;
    Ok(())
}

struct TemporaryDownload {
    path: Option<PathBuf>,
    file: Option<tokio::fs::File>,
}
impl TemporaryDownload {
    fn create(area: &UpdateArea) -> Result<Self> {
        area.revalidate()?;
        let path = area.path(&format!(".videoscan-update-{}.tmp", Uuid::new_v4()))?;
        let mut options = OpenOptions::new();
        options.create_new(true).read(true).write(true);
        secure_file_options(&mut options, true);
        let file = options.open(&path).context("无法创建更新临时文件")?;
        ensure!(
            file.metadata()?.is_file() && !is_reparse(&file.metadata()?),
            "更新临时文件不安全"
        );
        ensure_single_link(&file)?;
        Ok(Self {
            path: Some(path),
            file: Some(tokio::fs::File::from_std(file)),
        })
    }
    async fn close(&mut self) {
        if let Some(file) = self.file.take() {
            // Wait for any pending tokio filesystem operation before closing the
            // non-sharing Windows handle, including on the explicit cancel path.
            drop(file.into_std().await);
        }
    }
    async fn cleanup(&mut self) -> Result<()> {
        self.close().await;
        if let Some(path) = self.path.as_ref() {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("清除未验证的更新临时文件失败"),
            }
        }
        self.path = None;
        Ok(())
    }
}
impl Drop for TemporaryDownload {
    fn drop(&mut self) {
        self.file.take();
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}
struct ActiveDownload<'a>(&'a Mutex<Option<CancellationToken>>);
impl Drop for ActiveDownload<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

fn hash_open_file(file: &File, cancel: &CancellationToken) -> Result<(String, u64)> {
    let mut reader = file.try_clone().context("无法读取安装包校验句柄")?;
    reader.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    let mut buffer = vec![0u8; PROGRESS_BYTES as usize];
    loop {
        ensure!(!cancel.is_cancelled(), "更新下载已取消");
        let n = reader
            .read(&mut buffer)
            .context("读取安装包进行 SHA-256 校验失败")?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        ensure!(bytes <= MAX_INSTALLER_BYTES, "安装包超过 4 GiB 安全上限");
        hasher.update(&buffer[..n]);
    }
    ensure!(bytes > 0, "更新安装包为空文件");
    Ok((format!("{:x}", hasher.finalize()), bytes))
}
async fn hash_owned(file: File, cancel: CancellationToken) -> Result<(File, String, u64)> {
    tokio::task::spawn_blocking(move || {
        let (hash, size) = hash_open_file(&file, &cancel)?;
        Ok((file, hash, size))
    })
    .await
    .context("更新安装包校验任务失败")?
}
fn verify_receipt(receipt: &DownloadReceipt, hash: &str, size: u64) -> Result<()> {
    ensure!(
        hash == receipt.computed_sha256 && size == receipt.size_bytes,
        "安全校验失败：安装包内容与下载 receipt 不一致，文件可能已被篡改，请重新下载"
    );
    if let Some(expected) = &receipt.expected_sha256 {
        ensure!(
            hash == expected,
            "安全校验失败：安装包 SHA-256 与清单不一致，请重新下载"
        );
    }
    let version = parse_version(&receipt.version)?;
    ensure!(
        receipt.path.file_name().and_then(|n| n.to_str())
            == Some(safe_filename(&version, receipt.kind).as_str()),
        "安装包文件名与下载 receipt 的版本/类型不符"
    );
    Ok(())
}

/// An unforgeable, non-serializable capability created only after receipt + full
/// SHA verification. Windows holds both file and ancestor directory handles until
/// the capability is dropped, excluding file writes/deletes and directory renames.
#[derive(Debug)]
pub struct VerifiedInstaller {
    receipt: DownloadReceipt,
    file: File,
    area: UpdateArea,
    launched: AtomicBool,
}
impl VerifiedInstaller {
    pub fn path(&self) -> &Path {
        &self.receipt.path
    }

    /// Does not pause queues or exit the app; those actions belong to the command owner.
    /// No shell is used. MSI is always passed to the OS msiexec, never executed as an EXE.
    pub fn spawn_installer(&self, silent: bool) -> Result<()> {
        ensure!(
            !self.launched.load(Ordering::Acquire),
            "此安装包已经启动，请勿重复安装"
        );
        self.area.revalidate()?;
        self.area.assert_path(&self.receipt.path)?;
        let path_file = self.area.open_file(&self.receipt.path)?;
        let (hash, size) = hash_open_file(&path_file, &CancellationToken::new())?;
        verify_receipt(&self.receipt, &hash, size)?;
        // Re-hash the held capability handle too, not just a caller-supplied pathname.
        let (held_hash, held_size) = hash_open_file(&self.file, &CancellationToken::new())?;
        verify_receipt(&self.receipt, &held_hash, held_size)?;
        #[cfg(not(windows))]
        {
            let _ = silent;
            bail!("软件更新安装仅支持 Windows；此平台不会执行安装包");
        }
        #[cfg(windows)]
        {
            let program = match self.receipt.kind {
                InstallerKind::Exe => self.receipt.path.clone(),
                InstallerKind::Msi => system_msiexec()?,
            };
            let mut command = Command::new(program);
            command.args(installer_arguments(
                self.receipt.kind,
                &self.receipt.path,
                silent,
            ));
            command.current_dir(&self.area.root);
            ensure!(
                self.launched
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok(),
                "此安装包已经启动，请勿重复安装"
            );
            if let Err(error) = command.spawn() {
                self.launched.store(false, Ordering::Release);
                return Err(error).context("启动已验证的更新安装器失败");
            }
            Ok(())
        }
    }
}
fn installer_arguments(kind: InstallerKind, path: &Path, silent: bool) -> Vec<std::ffi::OsString> {
    let mut args = Vec::new();
    if kind == InstallerKind::Msi {
        args.extend([
            std::ffi::OsString::from("/i"),
            path.as_os_str().to_owned(),
            "/norestart".into(),
        ]);
        if silent {
            args.push("/qn".into());
        }
    } else if silent {
        args.push("/S".into());
    }
    args
}
#[cfg(windows)]
fn system_msiexec() -> Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    // SAFETY: writable buffer of the stated capacity; no retained pointer.
    let size = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        size > 0 && size < buffer.len(),
        "无法定位 Windows 系统 msiexec.exe"
    );
    Ok(PathBuf::from(OsString::from_wide(&buffer[..size])).join("msiexec.exe"))
}

#[cfg(test)]
#[path = "updater_tests.rs"]
mod tests;
