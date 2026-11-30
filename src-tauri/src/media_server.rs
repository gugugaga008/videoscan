//! Token-protected loopback streaming and independent, deduplicated browser preview proxies.
use crate::{
    ffmpeg_installer, frame_picker,
    models::{VideoMeta, VideoRecord},
    store::AppStore,
};
fn log_media_error(video_id: Option<&str>, message: String) {
    crate::runtime::log(crate::runtime::RuntimeLogEntry {
        module: "media_server".into(),
        stage: "playback".into(),
        level: "error".into(),
        message,
        video_id: video_id.map(str::to_owned),
        ..Default::default()
    });
}

use anyhow::{anyhow, ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tauri::{AppHandle, Emitter};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Child,
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackInfo {
    /// Recommended first-play URL: proxy > source(native/probe_native) > live stream.
    pub stream_url: String,
    /// Range-servable original file URL (/media?...).
    pub source_url: String,
    /// Realtime transcoding template; the frontend appends &start=<sec>&gen=<n>.
    pub live_url_template: String,
    /// "proxy" | "native" | "probe_native" | "live_transcode"
    pub playback_mode: String,
    pub proxy_ready: bool,
    pub proxy_generating: bool,
    /// "h264_nvenc" | "h264_qsv" | "h264_amf" | "libx264"
    pub hw_encoder: String,
    pub codec: String,
    pub pix_fmt: String,
    pub webview_compatible: bool,
    pub incompat_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewProxyProgress {
    pub video_id: String,
    pub percent: f64,
    /// generating | ready | error
    pub stage: String,
    pub message: String,
}

#[derive(Clone)]
struct ProxyJob {
    generation: String,
    file_path: String,
    output_dir: String,
    data_dir: PathBuf,
    source_stamp: FileStamp,
    token: CancellationToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}
fn file_stamp(path: &Path) -> Result<FileStamp> {
    let meta =
        fs::metadata(path).with_context(|| format!("无法读取媒体文件: {}", path.display()))?;
    ensure!(meta.is_file(), "媒体路径不是文件");
    Ok(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

#[derive(Clone, PartialEq, Eq)]
struct ProxyStamp {
    source_path: String,
    source: FileStamp,
    proxy: FileStamp,
}

/// One realtime live-transcode session. A new request anywhere immediately
/// cancels the previous token, killing its FFmpeg child within milliseconds.
#[allow(dead_code)]
struct LiveSession {
    video_id: String,
    start_sec: f64,
    generation: u64,
    token: CancellationToken,
}

pub struct MediaServer {
    store: Arc<AppStore>,
    app: Option<AppHandle>,
    address: SocketAddr,
    session_token: String,
    jobs: Mutex<HashMap<String, ProxyJob>>,
    validated: Mutex<HashMap<PathBuf, ProxyStamp>>,
    proxy_slots: Arc<Semaphore>,
    shutdown: CancellationToken,
    /// Probed once at startup: h264_nvenc → h264_qsv → h264_amf → libx264.
    hw_encoder: Mutex<Option<String>>, 
    /// The single active realtime transcode stream (global preemption).
    live: Mutex<Option<LiveSession>>,
    /// PIDs of live transcode children (removed only after kill+wait completes).
    live_pids: Mutex<std::collections::HashSet<u32>>,
    live_generation: std::sync::atomic::AtomicU64,
}

impl Drop for MediaServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        for job in self
            .jobs
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            job.token.cancel();
        }
        if let Some(live) = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            live.token.cancel();
        }
    }
}

impl MediaServer {
    /// Bind only the IPv4 loopback interface, once per application session.
    pub async fn start(store: Arc<AppStore>, app: Option<AppHandle>) -> Result<Arc<Self>> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .context("无法启动本地视频流服务")?;
        let address = listener.local_addr()?;
        let server = Arc::new(Self {
            store,
            app,
            address,
            session_token: uuid::Uuid::new_v4().simple().to_string(),
            jobs: Mutex::new(HashMap::new()),
            validated: Mutex::new(HashMap::new()),
            proxy_slots: Arc::new(Semaphore::new(1)),
            shutdown: CancellationToken::new(),
            hw_encoder: Mutex::new(None),
            live: Mutex::new(None),
            live_pids: Mutex::new(std::collections::HashSet::new()),
            live_generation: std::sync::atomic::AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&server);
        let shutdown = server.shutdown.clone();
        // Probe the best available hardware encoder once in the background; until it
        // finishes, live/offline transcoding safely falls back to libx264.
        {
            let weak = weak.clone();
            let shutdown = shutdown.clone();
            tauri::async_runtime::spawn(async move {
                tokio::select! {
                    _ = shutdown.cancelled() => {},
                    _ = probe_hardware_encoder(&weak) => {},
                }
            });
        }
        tauri::async_runtime::spawn(async move {
            let connections = Arc::new(Semaphore::new(32));
            loop {
                let incoming = tokio::select! {
                    _ = shutdown.cancelled() => break,
                    incoming = listener.accept() => incoming,
                };
                let (stream, peer) = match incoming {
                    Ok(incoming) => incoming,
                    Err(error) => {
                        log_media_error(None, format!("本地视频流连接失败: {error:#}"));
                        continue;
                    }
                };
                if !peer.ip().is_loopback() {
                    continue;
                }
                let Ok(permit) = connections.clone().try_acquire_owned() else {
                    continue;
                };
                let Some(server) = weak.upgrade() else { break };
                tauri::async_runtime::spawn(async move {
                    let _permit = permit;
                    // A player may close its previous range request while seeking; disconnects are expected.
                    let _ = server.serve_connection(stream).await;
                });
            }
        });
        Ok(server)
    }

    /// Only global storage operations should use this guard; unrelated video deletion stays available.
    pub fn has_active(&self) -> bool {
        !self
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// True while any realtime transcode child is alive (tests + diagnostics).
    pub fn live_active(&self) -> bool {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// PIDs of live-transcode children that are still alive; each PID is removed only
    /// after kill+wait completes, which lets tests prove instant preemption cleanup.
    pub fn live_child_pids(&self) -> Vec<u32> {
        self.live_pids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect()
    }

    /// Cancel the active realtime stream (called when the player leaves a video).
    pub fn stop_live(&self) {
        if let Some(session) = self.live.lock().unwrap_or_else(|e| e.into_inner()).take() {
            session.token.cancel();
        }
    }

    fn record(&self, id: &str) -> Result<VideoRecord> {
        self.store
            .get_video(id)?
            .ok_or_else(|| anyhow!("未找到视频记录，可能已从媒体库删除"))
    }

    /// Cached hardware encoder name; "libx264" until the startup probe finishes.
    pub fn hw_encoder(&self) -> String {
        self.hw_encoder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| "libx264".into())
    }

    fn url(&self, id: &str, kind: &str) -> String {
        let mut url =
            reqwest::Url::parse(&format!("http://{}/media", self.address)).expect("loopback URL");
        url.query_pairs_mut()
            .append_pair("video_id", id)
            .append_pair("kind", kind)
            .append_pair("token", &self.session_token);
        url.to_string()
    }

    fn live_url_template(&self, id: &str) -> String {
        format!(
            "http://{}/media/live?video_id={}&token={}",
            self.address, id, self.session_token
        )
    }

    fn binary(&self, probe: bool) -> Result<String> {
        let settings = self.store.load_settings();
        let (configured, name) = if probe {
            (&settings.ffprobe_path, "ffprobe")
        } else {
            (&settings.ffmpeg_path, "ffmpeg")
        };
        ffmpeg_installer::discover(configured, &self.store.data_dir(), name)
            .map(|(path, _)| path.to_string_lossy().into_owned())
            .with_context(|| format!("{name} 组件不可用，请先在设置中安装或检测 FFmpeg"))
    }

    fn metadata(&self, record: &VideoRecord) -> Result<VideoMeta> {
        if let Some(meta) = &record.meta {
            if !meta.codec.is_empty() && !meta.pix_fmt.is_empty() {
                return Ok(meta.clone());
            }
        }
        frame_picker::probe_video(Path::new(&record.file_path), &self.binary(true)?)
    }

    fn proxy_path(record: &VideoRecord) -> PathBuf {
        Path::new(&record.output_dir).join("preview_proxy.mp4")
    }

    fn valid_proxy(&self, record: &VideoRecord) -> Result<bool> {
        let proxy = Self::proxy_path(record);
        let Ok(proxy_stamp) = file_stamp(&proxy) else {
            return Ok(false);
        };
        let source_stamp = file_stamp(Path::new(&record.file_path))?;
        if proxy_stamp.len < 32
            || matches!((proxy_stamp.modified, source_stamp.modified), (Some(proxy), Some(source)) if proxy < source)
        {
            return Ok(false);
        }
        let stamp = ProxyStamp {
            source_path: record.file_path.clone(),
            source: source_stamp,
            proxy: proxy_stamp,
        };
        if self
            .validated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&proxy)
            == Some(&stamp)
        {
            return Ok(true);
        }
        let Ok(ffprobe) = self.binary(true) else {
            return Ok(false);
        };
        if validate_proxy(&proxy, &ffprobe).is_err() {
            return Ok(false);
        }
        self.validated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(proxy, stamp);
        Ok(true)
    }

    /// Performs small metadata/FFprobe reads. Wrap in spawn_blocking in IPC handlers.
    pub fn get_video_playback_info(&self, video_id: &str) -> Result<PlaybackInfo> {
        let record = self.record(video_id)?;
        ensure!(
            Path::new(&record.file_path).is_file(),
            "原视频不存在或已移动，请重新导入或使用现有真实帧预览"
        );
        let meta = self.metadata(&record)?;
        let proxy_ready = self.valid_proxy(&record)?;
        let proxy_generating = self
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(video_id)
            .is_some_and(|job| {
                job.matches(&record, &self.store.data_dir()) && !job.token.is_cancelled()
            });
        let compatible = is_webview_compatible(Path::new(&record.file_path), &meta);
        let source_url = self.url(video_id, "source");
        let live_url_template = self.live_url_template(video_id);
        let (playback_mode, stream_url) = if proxy_ready {
            ("proxy", self.url(video_id, "proxy"))
        } else {
            let native_probe = native_probe_class(Path::new(&record.file_path), &meta);
            match native_probe {
                // WebView2 definitely plays these directly; zero-cost instant start.
                NativeClass::Native => ("native", source_url.clone()),
                // HEVC/AV1 in an MP4-family container: let the frontend probe once
                // (1.8s), then remember the answer for this session.
                NativeClass::ProbeNative => ("probe_native", source_url.clone()),
                // MKV/AVI/WMV/TS/... or exotic bit depths: realtime transcode at once.
                NativeClass::Live => ("live_transcode", live_url_template.clone()),
            }
        };
        Ok(PlaybackInfo {
            stream_url,
            source_url,
            live_url_template,
            playback_mode: playback_mode.into(),
            proxy_ready,
            proxy_generating,
            hw_encoder: self.hw_encoder(),
            codec: meta.codec.clone(),
            pix_fmt: meta.pix_fmt.clone(),
            webview_compatible: compatible,
            incompat_reason: (!compatible).then(|| {
                format!(
                    "内置播放器可能不支持此编码/容器或音轨：{} / {} / {} / {}",
                    meta.codec,
                    meta.pix_fmt,
                    meta.profile,
                    if meta.audio_codec.is_empty() {
                        "无音轨"
                    } else {
                        &meta.audio_codec
                    }
                )
            }),
        })
    }

    /// Schedules work and immediately returns; repeated calls for the same source reuse one job.
    pub fn ensure_preview_proxy(self: &Arc<Self>, video_id: &str) -> Result<PlaybackInfo> {
        let mut info = self.get_video_playback_info(video_id)?;
        if info.proxy_ready {
            return Ok(info);
        }
        let record = self.record(video_id)?;
        let data_dir = self.store.data_dir();
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if jobs
            .get(video_id)
            .is_some_and(|job| job.matches(&record, &data_dir) && !job.token.is_cancelled())
        {
            info.proxy_generating = true;
            return Ok(info);
        }
        if let Some(previous) = jobs.remove(video_id) {
            previous.token.cancel();
        }
        let job = ProxyJob {
            generation: uuid::Uuid::new_v4().simple().to_string(),
            file_path: record.file_path.clone(),
            output_dir: record.output_dir.clone(),
            data_dir,
            source_stamp: file_stamp(Path::new(&record.file_path))?,
            token: CancellationToken::new(),
        };
        jobs.insert(video_id.to_owned(), job.clone());
        drop(jobs);
        let server = self.clone();
        let id = video_id.to_owned();
        tauri::async_runtime::spawn(async move {
            server.emit_proxy(&id, 0.0, "generating", "正在生成 720p 兼容预览流");
            let result = async {
                let _permit = server
                    .proxy_slots
                    .clone()
                    .acquire_owned()
                    .await
                    .context("预览代理通道已关闭")?;
                let worker = server.clone();
                let work_id = id.clone();
                let work_job = job.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    frame_picker::with_cancellation_token(work_job.token.clone(), || {
                        worker.generate_proxy(&work_id, &work_job)
                    })
                })
                .await
                .context("预览代理后台任务异常")?
            }
            .await;
            // Clear only this generation. A move/reimport may already have scheduled its replacement.
            let is_current = {
                let mut jobs = server.jobs.lock().unwrap_or_else(|e| e.into_inner());
                if jobs
                    .get(&id)
                    .is_some_and(|current| current.generation == job.generation)
                {
                    jobs.remove(&id);
                    true
                } else {
                    false
                }
            };
            if is_current {
                match result {
                    Ok(()) => server.emit_proxy(&id, 100.0, "ready", "兼容预览流已就绪"),
                    Err(error) => {
                        log_media_error(Some(&id), format!("预览转码失败：{error:#}"));
                        server.emit_proxy(&id, 0.0, "error", &format!("预览转码失败：{error:#}"))
                    }
                }
            }
        });
        info.proxy_generating = true;
        Ok(info)
    }

    /// Tier 2 is purely optional: cancel an in-flight offline proxy generation.
    pub fn cancel_preview_proxy(&self, video_id: &str) -> Result<PlaybackInfo> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = jobs.remove(video_id) {
            job.token.cancel();
            self.emit_proxy(
                video_id,
                0.0,
                "error",
                "已取消本地预览缓存任务",
            );
        }
        drop(jobs);
        self.get_video_playback_info(video_id)
    }

    fn emit_proxy(&self, video_id: &str, percent: f64, stage: &str, message: &str) {
        if let Some(app) = &self.app {
            if let Err(error) = app.emit(
                "preview-proxy-progress",
                PreviewProxyProgress {
                    video_id: video_id.to_owned(),
                    percent,
                    stage: stage.to_owned(),
                    message: message.to_owned(),
                },
            ) {
                log_media_error(Some(video_id), format!("预览代理事件发送失败: {error:#}"));
            }
        }
    }

    fn check_job(&self, id: &str, job: &ProxyJob) -> Result<VideoRecord> {
        ensure!(!job.token.is_cancelled(), "预览生成已取消");
        let record = self.record(id)?;
        ensure!(
            job.matches(&record, &self.store.data_dir()),
            "视频路径或数据目录已迁移，已丢弃旧预览任务"
        );
        ensure!(
            file_stamp(Path::new(&record.file_path))? == job.source_stamp,
            "原视频已变更，请重新生成预览"
        );
        Ok(record)
    }

    fn generate_proxy(&self, id: &str, job: &ProxyJob) -> Result<()> {
        let record = self.check_job(id, job)?;
        let ffmpeg = self.binary(false)?;
        let ffprobe = self.binary(true)?;
        let meta = self.metadata(&record)?;
        let output = Path::new(&record.output_dir);
        fs::create_dir_all(output).context("无法创建预览代理目录")?;
        let tmp = output.join(format!(".preview_proxy-{}.tmp.mp4", job.generation));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Err(error) = fs::remove_file(&self.0) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        log_media_error(
                            None,
                            format!("清理预览代理临时文件失败 [{}]: {error:#}", self.0.display()),
                        );
                    }
                }
            }
        }
        let _cleanup = Cleanup(tmp.clone());
        let mut encoder_args = offline_h264_args(&self.hw_encoder());
        encoder_args.push("-progress");
        encoder_args.push("pipe:1");
        let mut child = frame_picker::hidden_cmd(&ffmpeg)
            .args(["-v", "error", "-nostdin", "-y", "-i"]).arg(&record.file_path)
            .args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn", "-vf",
                "scale=w='min(1280,iw)':h='min(720,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p"])
            .args(&encoder_args)
            .args(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"])
            .arg(&tmp).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("无法启动预览转码 FFmpeg")?;
        let stdout = child.stdout.take().context("无法读取 FFmpeg 预览进度")?;
        let mut stderr = child.stderr.take().context("无法读取 FFmpeg 错误输出")?;
        let err_reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut tail = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let read = stderr.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..read]);
                if tail.len() > 16_384 {
                    tail.drain(..tail.len() - 16_384);
                }
            }
            Ok(tail)
        });
        let mut emitted = Instant::now() - Duration::from_secs(1);
        let read_result = (|| -> Result<()> {
            for line in BufReader::new(stdout).lines() {
                let line = line.context("读取 FFmpeg 预览进度失败")?;
                if let Some(value) = line.strip_prefix("out_time_us=") {
                    if let Ok(micros) = value.parse::<f64>() {
                        if emitted.elapsed() >= Duration::from_millis(400) {
                            self.check_job(id, job)?;
                            let percent = if meta.duration > 0.0 {
                                (micros / 1_000_000.0 / meta.duration * 100.0).clamp(0.0, 99.0)
                            } else {
                                0.0
                            };
                            self.emit_proxy(id, percent, "generating", "正在生成 720p 兼容预览流");
                            emitted = Instant::now();
                        }
                    }
                }
            }
            Ok(())
        })();
        if read_result.is_err() {
            job.token.cancel();
        }
        let status = child.wait().context("等待预览转码进程失败")?;
        let stderr = err_reader
            .join()
            .map_err(|_| anyhow!("FFmpeg 错误输出读取线程异常"))??;
        read_result?;
        ensure!(
            status.success(),
            "FFmpeg 预览转码失败 ({status}): {}",
            String::from_utf8_lossy(&stderr).trim()
        );
        validate_proxy(&tmp, &ffprobe).context("预览代理 MP4 校验失败")?;
        self.check_job(id, job)?;
        let dest = Self::proxy_path(&record);
        fs::rename(&tmp, &dest).context("原子安装预览代理失败")?;
        let installed_stamp = file_stamp(&dest)?;
        // A simultaneous delete/migration must never make this stale generation visible as ready.
        if let Err(error) = self.check_job(id, job) {
            if file_stamp(&dest).ok().as_ref() == Some(&installed_stamp) {
                if let Err(cleanup) = fs::remove_file(&dest) {
                    if cleanup.kind() != std::io::ErrorKind::NotFound {
                        return Err(cleanup).context(format!("{error:#}；删除旧预览代理失败"));
                    }
                }
            }
            return Err(error);
        }
        self.validated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&dest);
        Ok(())
    }
}

impl ProxyJob {
    fn matches(&self, record: &VideoRecord, data_dir: &Path) -> bool {
        self.file_path == record.file_path
            && self.output_dir == record.output_dir
            && self.data_dir == data_dir
    }
}

/// Container, video bit depth/chroma/profile, and audio must all be supported by WebView2.
pub fn is_webview_compatible(path: &Path, meta: &VideoMeta) -> bool {
    matches!(native_probe_class(path, meta), NativeClass::Native)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeClass {
    /// Standard H.264/VP8/VP9 8-bit: WebView2 plays the source file directly.
    Native,
    /// HEVC/AV1 inside an MP4-family container: many WebView2 installs decode
    /// these natively — probe once per session, fall back to live on failure.
    ProbeNative,
    /// Anything else (MKV/AVI/TS/exotic pix_fmt): start the live transcode at once.
    Live,
}

/// Three-tier playback classification for `PlaybackInfo.playback_mode`.
fn native_probe_class(path: &Path, meta: &VideoMeta) -> NativeClass {
    let ext = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let codec = meta.codec.to_ascii_lowercase();
    let pix_fmt = meta.pix_fmt.to_ascii_lowercase();
    let audio = meta.audio_codec.to_ascii_lowercase();
    if !matches!(pix_fmt.as_str(), "yuv420p" | "yuvj420p") {
        return NativeClass::Live;
    }
    match ext.as_str() {
        "mp4" | "m4v" => {
            if codec == "h264"
                && !["10", "4:2:2", "4:4:4"]
                    .iter()
                    .any(|value| meta.profile.contains(value))
                && matches!(audio.as_str(), "" | "aac" | "mp3")
            {
                NativeClass::Native
            } else if matches!(codec.as_str(), "hevc" | "h265" | "av1")
                && matches!(audio.as_str(), "" | "aac" | "mp3")
            {
                NativeClass::ProbeNative
            } else {
                NativeClass::Live
            }
        }
        "mov" => {
            // MOV is an MP4-family container: WebView2 handles H.264 directly and
            // often HEVC too (device dependent), so probe HEVC instead of forcing live.
            if matches!(codec.as_str(), "hevc" | "h265" | "av1") {
                NativeClass::ProbeNative
            } else {
                NativeClass::Live
            }
        }
        "webm" => {
            if matches!(codec.as_str(), "vp8" | "vp9")
                && matches!(audio.as_str(), "" | "opus" | "vorbis")
            {
                NativeClass::Native
            } else {
                NativeClass::Live
            }
        }
        _ => NativeClass::Live,
    }
}

/// Probe once at startup: NVIDIA → Intel → AMD → libx264. Each attempt uses a tiny
/// synthetic 1-frame source so failures resolve in well under 150 ms normally.
async fn probe_hardware_encoder(server: &std::sync::Weak<MediaServer>) {
    let ffmpeg = {
        let Some(server) = server.upgrade() else { return };
        let settings = server.store.load_settings();
        let Some((path, _)) = ffmpeg_installer::discover(
            &settings.ffmpeg_path,
            &server.store.data_dir(),
            "ffmpeg",
        ) else {
            return;
        };
        path.to_string_lossy().into_owned()
    };
    let mut encoder = "libx264".to_string();
    for candidate in ["h264_nvenc", "h264_qsv", "h264_amf"] {
        if probe_encoder_once(&ffmpeg, candidate).await {
            encoder = candidate.into();
            break;
        }
    }
    if let Some(server) = server.upgrade() {
        *server
            .hw_encoder
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(encoder);
    }
}

async fn probe_encoder_once(ffmpeg: &str, encoder: &str) -> bool {
    let mut command = ffmpeg_installer::hidden_command(ffmpeg);
    command
        .args([
            "-v", "error", "-nostdin", "-f", "lavfi", "-i",
            "color=c=black:s=256x144:d=0.1", "-frames:v", "1", "-pix_fmt", "yuv420p",
            "-c:v",
        ])
        .arg(encoder)
        .args(["-f", "null", "-"]);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let child = tokio::process::Command::from(command).kill_on_drop(true).spawn();
    match child {
        Ok(mut child) => {
            match tokio::time::timeout(Duration::from_millis(2500), child.wait()).await {
                Ok(Ok(status)) => status.success(),
                _ => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    false
                }
            }
        }
        Err(_) => false,
    }
}

/// Low-latency realtime encoder arguments for `/media/live`.
fn live_h264_args(encoder: &str) -> Vec<&'static str> {
    match encoder {
        "h264_nvenc" => vec![
            "-c:v", "h264_nvenc", "-preset", "p1", "-tune", "ull", "-rc", "vbr",
            "-cq", "26", "-b:v", "4M", "-maxrate", "6M", "-bufsize", "8M",
        ],
        "h264_qsv" => vec![
            "-c:v", "h264_qsv", "-preset", "veryfast", "-global_quality", "26",
        ],
        "h264_amf" => vec![
            "-c:v", "h264_amf", "-usage", "ultralowlatency", "-quality", "speed",
        ],
        _ => vec![
            "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency",
            "-crf", "25", "-threads", "0",
        ],
    }
}

/// Offline proxy cache encoder arguments (quality-biased, still hardware-accelerated).
fn offline_h264_args(encoder: &str) -> Vec<&'static str> {
    match encoder {
        "h264_nvenc" => vec![
            "-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "25", "-b:v", "0",
        ],
        "h264_qsv" => vec![
            "-c:v", "h264_qsv", "-preset", "medium", "-global_quality", "25",
        ],
        "h264_amf" => vec![
            "-c:v", "h264_amf", "-usage", "transcoding", "-quality", "balanced",
        ],
        _ => vec![
            "-c:v", "libx264", "-preset", "ultrafast", "-crf", "25",
            "-profile:v", "high", "-level", "4.1", "-threads", "0",
        ],
    }
}

fn validate_proxy(path: &Path, ffprobe: &str) -> Result<()> {
    ensure!(file_stamp(path)?.len >= 32, "代理 MP4 为空或已截断");
    let mut header = [0u8; 12];
    fs::File::open(path)?.read_exact(&mut header)?;
    ensure!(&header[4..8] == b"ftyp", "代理文件不是 MP4 容器");
    let meta = frame_picker::probe_video(path, ffprobe)?;
    ensure!(
        meta.width > 0 && meta.height > 0 && meta.duration.is_finite() && meta.duration > 0.0,
        "代理没有有效视频轨或时长"
    );
    ensure!(
        meta.codec == "h264"
            && meta.pix_fmt == "yuv420p"
            && matches!(meta.audio_codec.as_str(), "" | "aac"),
        "代理不是 H.264 8-bit / AAC 兼容编码"
    );
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum MediaKind {
    Source,
    Proxy,
    /// Realtime fMP4 transcode starting at a given second.
    Live { start_sec: f64 },
}

struct MediaRequest {
    head: bool,
    video_id: String,
    kind: MediaKind,
    range: Option<String>,
}

fn parse_request(raw: &str, token: &str) -> std::result::Result<MediaRequest, u16> {
    let mut lines = raw.split("\r\n");
    let request_line = lines.next().ok_or(400u16)?;
    let words = request_line.split_whitespace().collect::<Vec<_>>();
    if words.len() != 3 || !matches!(words[2], "HTTP/1.0" | "HTTP/1.1") {
        return Err(400);
    }
    if !matches!(words[0], "GET" | "HEAD") {
        return Err(405);
    }
    // Only two exact routes and a small known query-key set; never accept a disk path.
    let (path, query) = words[1].split_once('?').ok_or(403u16)?;
    let live = match path {
        "/media" => false,
        "/media/live" => true,
        _ => return Err(403),
    };
    if query.contains('#') {
        return Err(403);
    }
    let url =
        reqwest::Url::parse(&format!("http://127.0.0.1/media?{query}")).map_err(|_| 403u16)?;
    let mut params = HashMap::new();
    for (name, value) in url.query_pairs() {
        let allowed = if live {
            matches!(name.as_ref(), "video_id" | "token" | "start" | "gen")
        } else {
            matches!(name.as_ref(), "video_id" | "kind" | "token")
        };
        if !allowed || params.insert(name.into_owned(), value.into_owned()).is_some() {
            return Err(403);
        }
    }
    if params.get("token").map(String::as_str) != Some(token) {
        return Err(403);
    }
    let video_id = params
        .remove("video_id")
        .filter(|id| !id.is_empty() && id.len() <= 512)
        .ok_or(403u16)?;
    let kind = if live {
        let start = params
            .get("start")
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0);
        if !start.is_finite() || start < 0.0 {
            return Err(403);
        }
        MediaKind::Live { start_sec: start }
    } else {
        match params.get("kind").map(String::as_str) {
            Some("source") => MediaKind::Source,
            Some("proxy") => MediaKind::Proxy,
            _ => return Err(403),
        }
    };
    let mut range = None;
    let mut names = std::collections::HashSet::new();
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').ok_or(400u16)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(400);
        }
        let name = name.to_ascii_lowercase();
        if !names.insert(name.clone()) {
            return Err(400);
        }
        if name == "range" {
            range = Some(value.trim().to_owned());
        }
    }
    Ok(MediaRequest {
        head: words[0] == "HEAD",
        video_id,
        kind,
        range,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ByteRange {
    start: u64,
    end: u64,
}

fn parse_range(value: &str, length: u64) -> std::result::Result<ByteRange, ()> {
    let value = value.strip_prefix("bytes=").ok_or(())?;
    if value.contains(',') || length == 0 {
        return Err(());
    }
    let (start, end) = value.split_once('-').ok_or(())?;
    let number = |text: &str| -> std::result::Result<u64, ()> {
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        text.parse().map_err(|_| ())
    };
    if start.is_empty() {
        let suffix = number(end)?;
        if suffix == 0 {
            return Err(());
        }
        return Ok(ByteRange {
            start: length.saturating_sub(suffix),
            end: length - 1,
        });
    }
    let start = number(start)?;
    if start >= length {
        return Err(());
    }
    let end = if end.is_empty() {
        length - 1
    } else {
        number(end)?.min(length - 1)
    };
    if end < start {
        return Err(());
    }
    Ok(ByteRange { start, end })
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "ts" | "mts" | "m2ts" => "video/mp2t",
        _ => "application/octet-stream",
    }
}

async fn write_headers(
    stream: &mut TcpStream,
    status: u16,
    length: u64,
    content_type: &str,
    extra: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        431 => "Request Header Fields Too Large",
        _ => "Internal Server Error",
    };
    let header = format!("HTTP/1.1 {status} {reason}\r\nContent-Length: {length}\r\nContent-Type: {content_type}\r\nAccept-Ranges: bytes\r\nConnection: close\r\nCache-Control: private, no-store\r\nX-Content-Type-Options: nosniff\r\nAccess-Control-Allow-Origin: *\r\nCross-Origin-Resource-Policy: cross-origin\r\n{extra}\r\n");
    stream.write_all(header.as_bytes()).await
}

async fn reject(
    stream: &mut TcpStream,
    status: u16,
    head: bool,
    extra: &str,
) -> std::io::Result<()> {
    let body = format!("HTTP {status}\n");
    write_headers(
        stream,
        status,
        body.len() as u64,
        "text/plain; charset=utf-8",
        extra,
    )
    .await?;
    if !head {
        stream.write_all(body.as_bytes()).await?;
    }
    Ok(())
}

/// Removes this handler's live registration on drop — but only if preemption has
/// not already installed a newer session.
struct LiveRegistration {
    server: Arc<MediaServer>,
    generation: u64,
}
impl Drop for LiveRegistration {
    fn drop(&mut self) {
        let mut live = self.server.live.lock().unwrap_or_else(|e| e.into_inner());
        if live
            .as_ref()
            .is_some_and(|session| session.generation == self.generation)
        {
            *live = None;
        }
    }
}

/// Tracks a live FFmpeg PID; the PID stays listed until this guard drops, which
/// happens only after the handler has killed and reaped the child.
struct LivePidGuard {
    server: Arc<MediaServer>,
    pid: Option<u32>,
}
impl LivePidGuard {
    fn install(server: &Arc<MediaServer>, child: &Child) -> Self {
        let pid = child.id();
        if let Some(pid) = pid {
            server
                .live_pids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
            .insert(pid);
        }
        Self {
            server: server.clone(),
            pid,
        }
    }
}
impl Drop for LivePidGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.take() {
            self.server
                .live_pids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
            .remove(&pid);
        }
    }
}

impl MediaServer {
    /// Tier 1: realtime segmented-MP4 streaming. A new request anywhere preempts
    /// the previous FFmpeg within milliseconds; hardware encoders silently fall
    /// back to libx264 when they fail on a specific input.
    #[allow(clippy::too_many_lines)]
    async fn serve_live(
        self: &Arc<Self>,
        mut stream: TcpStream,
        video_id: String,
        start_sec: f64,
    ) -> Result<()> {
        let server = self.clone();
        let id = video_id.clone();
        let lookup = tokio::task::spawn_blocking(move || -> Result<(String, String)> {
            let record = server.record(&id)?;
            ensure!(
                Path::new(&record.file_path).is_file(),
                "原视频不存在或已移动，无法启动实时兼容流"
            );
            let ffmpeg = server.binary(false)?;
            Ok((record.file_path, ffmpeg))
        })
        .await
        .context("实时流准备工作线程失败")?;
        let (file_path, ffmpeg) = match lookup {
            Ok(value) => value,
            Err(error) => {
                log_media_error(
                    Some(&video_id),
                    format!("实时流源视频不可用: {error:#}"),
                );
                reject(&mut stream, 404, false, "").await.ok();
                return Ok(());
            }
        };

        // Preempt any previous live stream and register this session.
        let generation = self
            .live_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let token = CancellationToken::new();
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(previous) = live.take() {
                previous.token.cancel();
            }
            *live = Some(LiveSession {
                video_id: video_id.clone(),
                start_sec,
                generation,
                token: token.clone(),
            });
        }
        let _registration = LiveRegistration {
            server: self.clone(),
            generation,
        };
        let mut pid_guards: Vec<LivePidGuard> = Vec::new();
        let shutdown = self.shutdown.clone();
        let mut buffer = vec![0u8; 32 * 1024];

        // Try the probed hardware encoder first, then libx264. Both attempts wait
        // for real first bytes BEFORE any HTTP header is committed, stay responsive
        // to preemption, and kill their child when cancelled or data-less.
        let hw_encoder = self.hw_encoder();
        let mut attempts: Vec<&str> = vec![hw_encoder.as_str()];
        if hw_encoder != "libx264" {
            attempts.push("libx264");
        }
        let mut child = None;
        let mut stdout = None;
        let mut first_len = 0usize;
        for encoder in attempts {
            let candidate = spawn_live_child(&ffmpeg, &file_path, start_sec, &encoder).await;
            let mut candidate = match candidate {
                Ok(candidate) => candidate,
                Err(error) => {
                    log_media_error(Some(&video_id), format!("启动实时转码失败 ({encoder}): {error:#}"));
                    continue;
                }
            };
            pid_guards.push(LivePidGuard::install(self, &candidate));
            let Some(mut candidate_stdout) = candidate.stdout.take() else {
                continue;
            };
            let read = tokio::select! {
                biased;
                _ = token.cancelled() => {
                    let _ = candidate.start_kill();
                    let _ = candidate.wait().await;
                    return Ok(());
                }
                _ = shutdown.cancelled() => {
                    let _ = candidate.start_kill();
                    let _ = candidate.wait().await;
                    return Ok(());
                }
                read = tokio::time::timeout(Duration::from_secs(5), candidate_stdout.read(&mut buffer)) => read,
            };
            match read {
                Ok(Ok(len)) if len > 0 => {
                    child = Some(candidate);
                    stdout = Some(candidate_stdout);
                    first_len = len;
                    break;
                }
                _ => {
                    // This encoder produced nothing for this input: kill and try next.
                    let _ = candidate.start_kill();
                    let _ = candidate.wait().await;
                }
            }
        }
        let (Some(mut child), Some(mut stdout)) = (child, stdout) else {
            log_media_error(Some(&video_id), "实时转码未能产生任何数据".into());
            reject(&mut stream, 500, false, "").await.ok();
            return Ok(());
        };

        // Real data exists: commit the 200 chunked response, then stream fMP4 bytes.
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nCross-Origin-Resource-Policy: cross-origin\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
        if stream.write_all(headers.as_bytes()).await.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Ok(());
        }

        // Both the pipe read AND the socket write must stay interruptible: a paused
        // player can fill the TCP buffer, so preemption has to cut through a blocked
        // write instantly instead of waiting for the network to drain.
        let mut pending: Option<usize> = Some(first_len);
        loop {
            let Some(len) = pending.take() else { break };
            let write_result = tokio::select! {
                biased;
                _ = token.cancelled() => break,
                _ = shutdown.cancelled() => break,
                write_result = write_chunk(&mut stream, &buffer[..len]) => write_result,
            };
            if write_result.is_err() {
                break;
            }
            let read = tokio::select! {
                biased;
                _ = token.cancelled() => break,
                _ = shutdown.cancelled() => break,
                read = stdout.read(&mut buffer) => read,
            };
            match read {
                Ok(0) => break,
                Ok(next) => pending = Some(next),
                Err(_) => break,
            }
        }

        // Finish the chunked body only when the stream ended naturally; every
        // remaining socket write stays interruptible so preemption is never stuck
        // behind a full TCP buffer of a paused player.
        let _ = tokio::select! {
            biased;
            _ = token.cancelled() => {},
            _ = shutdown.cancelled() => {},
            _ = stream.write_all(b"0\r\n\r\n") => {},
        };
        let _ = child.start_kill();
        let _ = child.wait().await;
        Ok(())
    }
}

async fn write_chunk(stream: &mut TcpStream, chunk: &[u8]) -> std::io::Result<()> {
    stream.write_all(format!("{:x}\r\n", chunk.len()).as_bytes()).await?;
    stream.write_all(chunk).await?;
    stream.write_all(b"\r\n").await
}

fn live_child_command(
    ffmpeg: &str,
    file_path: &str,
    start_sec: f64,
    encoder: &str,
) -> std::process::Command {
    let mut command = ffmpeg_installer::hidden_command(ffmpeg);
    // -ss before -i for millisecond-level keyframe jumps.
    command
        .args(["-v", "error", "-nostdin"])
        .arg("-ss")
        .arg(format!("{start_sec:.3}"))
        .arg("-i")
        .arg(file_path)
        .args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn"])
        .arg("-vf")
        .arg("scale=w='min(1280,iw)':h='min(720,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p");
    let mut encoder_args = live_h264_args(encoder);
    encoder_args.extend_from_slice(&["-g", "48", "-keyint_min", "48", "-sc_threshold", "0"]);
    command.args(&encoder_args);
    command
        .args([
            "-c:a", "aac", "-b:a", "128k", "-ac", "2", "-f", "mp4",
            "-movflags", "frag_keyframe+empty_moov+default_base_moof",
        ])
        .arg("pipe:1");
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    command
}

async fn spawn_live_child(
    ffmpeg: &str,
    file_path: &str,
    start_sec: f64,
    encoder: &str,
) -> Result<Child> {
    let command = live_child_command(ffmpeg, file_path, start_sec, encoder);
    let child = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("无法启动实时转码 FFmpeg ({encoder})"))?;
    Ok(child)
}

impl MediaServer {
    async fn serve_connection(self: Arc<Self>, mut stream: TcpStream) -> Result<()> {
        let mut headers = Vec::with_capacity(2048);
        let header_end = loop {
            if let Some(end) = headers.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
            if headers.len() >= 16_384 {
                reject(&mut stream, 431, false, "").await?;
                return Ok(());
            }
            let mut buf = [0u8; 1024];
            let read = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf))
                .await
                .context("媒体请求头超时")??;
            if read == 0 {
                return Ok(());
            }
            headers.extend_from_slice(&buf[..read]);
        };
        let head = headers.starts_with(b"HEAD ");
        let request = match std::str::from_utf8(&headers[..header_end])
            .ok()
            .and_then(|raw| parse_request(raw, &self.session_token).ok())
        {
            Some(request) => request,
            None => {
                let status = std::str::from_utf8(&headers[..header_end])
                    .ok()
                    .and_then(|raw| parse_request(raw, &self.session_token).err())
                    .unwrap_or(400);
                reject(
                    &mut stream,
                    status,
                    head,
                    if status == 405 {
                        "Allow: GET, HEAD\r\n"
                    } else {
                        ""
                    },
                )
                .await?;
                return Ok(());
            }
        };
        if let MediaKind::Live { start_sec } = request.kind {
            self.serve_live(stream, request.video_id, start_sec).await?;
            return Ok(());
        }
        let lookup = self.clone();
        let id = request.video_id.clone();
        let kind = request.kind;
        let authorized =
            tauri::async_runtime::spawn_blocking(move || -> Result<Option<PathBuf>> {
                let Some(record) = lookup.store.get_video(&id)? else {
                    return Ok(None);
                };
                match kind {
                    MediaKind::Source => Ok(Some(PathBuf::from(record.file_path))),
                    MediaKind::Proxy => Ok(lookup
                        .valid_proxy(&record)?
                        .then(|| Self::proxy_path(&record))),
                    // Live requests are served before this blocking lookup.
                    MediaKind::Live { .. } => Ok(None),
                }
            })
            .await?;
        let path = match authorized {
            Ok(Some(path)) => path,
            Ok(None) => {
                reject(&mut stream, 404, head, "").await?;
                return Ok(());
            }
            Err(_) => {
                reject(&mut stream, 500, head, "").await?;
                return Ok(());
            }
        };
        let mut file = match tokio::fs::File::open(&path).await {
            Ok(file) => file,
            Err(error) => {
                reject(
                    &mut stream,
                    if error.kind() == std::io::ErrorKind::NotFound {
                        404
                    } else {
                        403
                    },
                    head,
                    "",
                )
                .await?;
                return Ok(());
            }
        };
        let metadata = file.metadata().await?;
        if !metadata.is_file() {
            reject(&mut stream, 404, head, "").await?;
            return Ok(());
        }
        let total = metadata.len();
        // RFC 9110: Range applies to GET. HEAD reports the full representation, without a body.
        let range = if request.head {
            None
        } else {
            match request
                .range
                .as_deref()
                .map(|value| parse_range(value, total))
                .transpose()
            {
                Ok(range) => range,
                Err(()) => {
                    reject(
                        &mut stream,
                        416,
                        false,
                        &format!("Content-Range: bytes */{total}\r\n"),
                    )
                    .await?;
                    return Ok(());
                }
            }
        };
        let (status, start, length, extra) = match range {
            Some(range) => (
                206,
                range.start,
                range.end - range.start + 1,
                format!(
                    "Content-Range: bytes {}-{}/{total}\r\n",
                    range.start, range.end
                ),
            ),
            None => (200, 0, total, String::new()),
        };
        write_headers(&mut stream, status, length, content_type(&path), &extra).await?;
        if request.head || length == 0 {
            return Ok(());
        }
        file.seek(std::io::SeekFrom::Start(start)).await?;
        let mut remaining = length;
        let mut buffer = [0u8; 65_536];
        while remaining > 0 {
            let limit = remaining.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..limit]).await?;
            ensure!(read != 0, "媒体流读取时文件被截断");
            tokio::time::timeout(Duration::from_secs(30), stream.write_all(&buffer[..read]))
                .await
                .context("媒体流发送超时")??;
            remaining -= read as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("videoscan-media-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(fs::canonicalize(path).unwrap())
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture_record(store: &AppStore, root: &Path, meta: Option<VideoMeta>) -> VideoRecord {
        let record = serde_json::from_value(json!({
            "id":"test-video", "filePath":root.join("source.mp4").to_string_lossy(), "filename":"source.mp4",
            "outputDir":root.join("artifacts").to_string_lossy(), "status":"idle", "errorMessage":null,
            "meta":meta, "extraction":null, "overview":null, "detailResults":[], "enriched":null,
            "createdAt":"2026-01-01T00:00:00Z", "updatedAt":"2026-01-01T00:00:00Z"
        })).unwrap();
        store.upsert_video(&record).unwrap();
        record
    }

    fn meta(codec: &str, pix_fmt: &str, audio: &str) -> VideoMeta {
        VideoMeta {
            codec: codec.into(),
            pix_fmt: pix_fmt.into(),
            audio_codec: audio.into(),
            profile: "High".into(),
            width: 320,
            height: 180,
            fps: 12.0,
            duration: 2.0,
            size_mb: 1.0,
        }
    }

    #[test]
    fn codec_container_bit_depth_and_audio_compatibility() {
        assert!(is_webview_compatible(
            Path::new("source.MP4"),
            &meta("h264", "yuv420p", "aac")
        ));
        assert!(is_webview_compatible(
            Path::new("silent.mp4"),
            &meta("h264", "yuv420p", "")
        ));
        assert!(!is_webview_compatible(
            Path::new("source.mp4"),
            &meta("hevc", "yuv420p10le", "aac")
        ));
        assert!(!is_webview_compatible(
            Path::new("source.mp4"),
            &meta("h264", "yuv420p10le", "aac")
        ));
        assert!(!is_webview_compatible(
            Path::new("source.mp4"),
            &meta("h264", "yuv420p", "pcm_s16le")
        ));
        assert!(!is_webview_compatible(
            Path::new("source.mp4"),
            &meta("h264", "yuv420p", "ac3")
        ));
        for extension in ["mov", "mkv", "avi", "mts"] {
            assert!(!is_webview_compatible(
                Path::new(&format!("source.{extension}")),
                &meta("h264", "yuv420p", "aac")
            ));
        }
        for codec in ["vp8", "vp9"] {
            assert!(is_webview_compatible(
                Path::new("source.webm"),
                &meta(codec, "yuv420p", "opus")
            ));
            assert!(is_webview_compatible(
                Path::new("source.webm"),
                &meta(codec, "yuv420p", "vorbis")
            ));
            assert!(!is_webview_compatible(
                Path::new("source.webm"),
                &meta(codec, "yuv420p", "aac")
            ));
            assert!(!is_webview_compatible(
                Path::new("source.webm"),
                &meta(codec, "yuv420p10le", "opus")
            ));
        }
    }

    #[test]
    fn ranges_are_bounded_and_reject_invalid_or_multiple_ranges() {
        assert_eq!(
            parse_range("bytes=0-1023", 4096),
            Ok(ByteRange {
                start: 0,
                end: 1023
            })
        );
        assert_eq!(
            parse_range("bytes=4000-", 4096),
            Ok(ByteRange {
                start: 4000,
                end: 4095
            })
        );
        assert_eq!(
            parse_range("bytes=-100", 4096),
            Ok(ByteRange {
                start: 3996,
                end: 4095
            })
        );
        assert_eq!(
            parse_range("bytes=-9999", 4096),
            Ok(ByteRange {
                start: 0,
                end: 4095
            })
        );
        assert_eq!(
            parse_range("bytes=4095-9999", 4096),
            Ok(ByteRange {
                start: 4095,
                end: 4095
            })
        );
        for range in [
            "bytes=4096-",
            "bytes=2-1",
            "bytes=-0",
            "bytes=0-1,3-4",
            "items=0-1",
            "bytes=0-18446744073709551616",
            "bytes=+0-1",
            "bytes=0--1",
        ] {
            assert!(parse_range(range, 4096).is_err(), "{range}");
        }
        assert!(parse_range("bytes=0-0", 0).is_err());
    }

    #[tokio::test]
    async fn real_http_authorization_range_head_suffix_and_416() {
        let root = TestDir::new();
        let store = Arc::new(AppStore::open(&root.0).unwrap());
        let data = (0..4096).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        fs::write(root.0.join("source.mp4"), &data).unwrap();
        fixture_record(&store, &root.0, None);
        let server = MediaServer::start(store.clone(), None).await.unwrap();
        assert_eq!(
            server.address.ip(),
            std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        assert_ne!(server.address.port(), 0);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let url = server.url("test-video", "source");
        for target in [
            format!(
                "http://{}/media?video_id=test-video&kind=source",
                server.address
            ),
            format!(
                "http://{}/media?video_id=test-video&kind=source&token=wrong",
                server.address
            ),
            format!("{url}&token={}", server.session_token),
            format!("{url}&video_id=another"),
            format!("{url}&kind=proxy"),
            format!("{url}&path=C%3A%2FWindows%2Fwin.ini"),
            server.url("test-video", "unknown"),
        ] {
            assert_eq!(client.get(target).send().await.unwrap().status(), 403);
        }
        let response = client
            .get(&url)
            .header("Range", "bytes=0-1023")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 206);
        assert_eq!(response.headers()["content-range"], "bytes 0-1023/4096");
        assert_eq!(response.headers()["content-length"], "1024");
        assert_eq!(response.headers()["accept-ranges"], "bytes");
        assert_eq!(response.headers()["content-type"], "video/mp4");
        assert_eq!(response.bytes().await.unwrap().as_ref(), &data[..1024]);
        let response = client.head(&url).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-length"], "4096");
        assert!(response.bytes().await.unwrap().is_empty());
        let response = client
            .head(&url)
            .header("Range", "bytes=0-1023")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.bytes().await.unwrap().is_empty());
        let response = client
            .get(&url)
            .header("Range", "bytes=-321")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 206);
        assert_eq!(response.headers()["content-range"], "bytes 3775-4095/4096");
        assert_eq!(response.bytes().await.unwrap().as_ref(), &data[3775..]);
        let response = client
            .get(&url)
            .header("Range", "bytes=4090-")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 206);
        assert_eq!(response.bytes().await.unwrap().as_ref(), &data[4090..]);
        for range in ["bytes=4096-", "bytes=9-1", "bytes=-0", "bytes=0-1,3-4"] {
            let response = client
                .get(&url)
                .header("Range", range)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 416, "{range}");
            assert_eq!(response.headers()["content-range"], "bytes */4096");
        }
        let response = client.get(&url).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), data.as_slice());
        assert_eq!(client.post(&url).send().await.unwrap().status(), 405);
        store.delete_video("test-video", false).unwrap();
        assert_eq!(client.get(&url).send().await.unwrap().status(), 404);
        server.shutdown.cancel();
    }

    #[tokio::test]
    async fn real_hevc_10bit_proxy_is_deduplicated_validated_and_playable() {
        let root = TestDir::new();
        let ffmpeg = frame_picker::resolve_binary("", "ffmpeg");
        let source = root.0.join("source.mp4");
        let mut command = frame_picker::hidden_cmd(&ffmpeg);
        let status = command
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=44100",
                "-t",
                "2",
                "-c:v",
                "libx265",
                "-pix_fmt",
                "yuv420p10le",
                "-preset",
                "ultrafast",
                "-x265-params",
                "pools=1:frame-threads=1:log-level=error",
                "-c:a",
                "aac",
            ])
            .arg(&source)
            .status()
            .expect("真实 FFmpeg/libx265 是 HEVC 验收测试的必要依赖");
        assert!(status.success());
        let store = Arc::new(AppStore::open(&root.0).unwrap());
        let record = fixture_record(&store, &root.0, None);
        let server = MediaServer::start(store, None).await.unwrap();
        let before = server.get_video_playback_info(&record.id).unwrap();
        assert_eq!(before.codec, "hevc");
        assert_eq!(before.pix_fmt, "yuv420p10le");
        assert!(!before.webview_compatible && !before.proxy_ready);
        // Holding the slot proves ensure returns without waiting for transcode completion.
        let permit = server.proxy_slots.clone().acquire_owned().await.unwrap();
        assert!(
            server
                .ensure_preview_proxy(&record.id)
                .unwrap()
                .proxy_generating
        );
        assert!(
            server
                .ensure_preview_proxy(&record.id)
                .unwrap()
                .proxy_generating
        );
        assert_eq!(server.jobs.lock().unwrap().len(), 1);
        assert!(server.has_active());
        drop(permit);
        tokio::time::timeout(Duration::from_secs(30), async {
            while server.has_active() {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("HEVC 10-bit 预览转码应在 30 秒内完成");
        let ready = server.get_video_playback_info(&record.id).unwrap();
        assert!(ready.proxy_ready && !ready.proxy_generating);
        assert!(ready.stream_url.contains("kind=proxy"));
        let proxy = MediaServer::proxy_path(&record);
        validate_proxy(&proxy, &frame_picker::resolve_binary("", "ffprobe")).unwrap();
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(&ready.stream_url)
            .header("Range", "bytes=0-1023")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 206);
        assert_eq!(response.bytes().await.unwrap().len(), 1024);
        assert!(!fs::read_dir(&record.output_dir).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".tmp.")));
        assert!(server.ensure_preview_proxy(&record.id).unwrap().proxy_ready);
        assert!(!server.has_active());
        server.shutdown.cancel();
    }

    #[tokio::test]
    async fn playback_info_classifies_three_tier_modes() {
        let root = TestDir::new();
        let store = Arc::new(AppStore::open(&root.0).unwrap());
        let source = root.0.join("source.mp4");
        fs::write(&source, b"placeholder").unwrap();
        let record = fixture_record(&store, &root.0, Some(meta("h264", "yuv420p", "aac")));
        let server = MediaServer::start(store.clone(), None).await.unwrap();
        let native = server.get_video_playback_info(&record.id).unwrap();
        assert_eq!(native.playback_mode, "native");
        assert!(native.webview_compatible);
        assert_eq!(native.stream_url, native.source_url);
        assert!(native.live_url_template.contains("/media/live?"));
        assert!(!native.live_url_template.contains("kind="));
        assert!(!native.proxy_ready);
        // 10-bit HEVC in MP4 goes straight to the realtime transcode (Tier 1).
        let mutate = |key: &str, value: Value| {
            let current = store.get_video(&record.id).unwrap().unwrap();
            let mut value_json = serde_json::to_value(&current).unwrap();
            value_json["meta"][key] = value;
            let updated: VideoRecord = serde_json::from_value(value_json).unwrap();
            store.upsert_video(&updated).unwrap();
        };
        mutate("codec", json!("hevc"));
        mutate("pixFmt", json!("yuv420p10le"));
        let live_class = server.get_video_playback_info(&record.id).unwrap();
        assert_eq!(live_class.playback_mode, "live_transcode");
        assert_eq!(live_class.stream_url, live_class.live_url_template);
        // 8-bit HEVC inside MP4 gets the one-shot native probe instead of forced transcoding.
        mutate("pixFmt", json!("yuv420p"));
        let probe = server.get_video_playback_info(&record.id).unwrap();
        assert_eq!(probe.playback_mode, "probe_native");
        assert!(!probe.webview_compatible);
        assert_eq!(probe.stream_url, probe.source_url);
        assert!(["libx264", "h264_nvenc", "h264_qsv", "h264_amf"]
            .contains(&probe.hw_encoder.as_str()));
        server.shutdown.cancel();
    }

    #[tokio::test]
    async fn live_stream_authorization_chunked_fmp4_and_instant_preemption() {
        let root = TestDir::new();
        let ffmpeg = frame_picker::resolve_binary("", "ffmpeg");
        let source = root.0.join("source.mp4");
        // 180 s so a live stream cannot finish before the preemption assertions run.
        let status = frame_picker::hidden_cmd(&ffmpeg)
            .args([
                "-v", "error", "-nostdin", "-y", "-f", "lavfi",
                "-i", "testsrc2=s=320x180:r=12", "-t", "180",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
                "-c:a", "aac",
            ])
            .arg(&source)
            .status()
            .expect("真实 FFmpeg 是实时流验收测试的必要依赖");
        assert!(status.success());
        let store = Arc::new(AppStore::open(&root.0).unwrap());
        fixture_record(&store, &root.0, None);
        let server = MediaServer::start(store, None).await.unwrap();
        let base = format!("http://{}", server.address);
        let token = server.session_token.clone();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        // Security: token checks, no disk paths, bounded start seconds.
        for url in [
            format!("{base}/media/live?video_id=test-video"),
            format!("{base}/media/live?video_id=test-video&token=wrong"),
            format!("{base}/media/live?token={token}"),
            format!("{base}/media/live?video_id=test-video&token={token}&path=C%3A%2FWindows%2Fwin.ini"),
            format!("{base}/media/live?video_id=test-video&token={token}&start=-3"),
            format!("{base}/media/live?video_id=test-video&token={token}&kind=source"),
        ] {
            assert_eq!(client.get(url).send().await.unwrap().status(), 403);
        }
        // Unknown video: no streaming, a clean 404.
        assert_eq!(
            client
                .get(format!(
                    "{base}/media/live?video_id=missing&token={token}&start=0"
                ))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        // A valid live request returns a chunked fMP4 H.264/AAC stream.
        let live = format!("{base}/media/live?video_id=test-video&token={token}&start=0&gen=1");
        let mut response = client.get(&live).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "video/mp4");
        assert_eq!(response.headers()["transfer-encoding"], "chunked");
        let mut head = Vec::new();
        while let Some(chunk) = response.chunk().await.unwrap() {
            head.extend_from_slice(&chunk);
            if head.len() >= 200_000 {
                break;
            }
        }
        assert!(head.len() > 1_500, "live fMP4 head too small: {}", head.len());
        assert_eq!(&head[4..8], b"ftyp");
        assert!(head.windows(4).any(|w| w == b"moov"), "fMP4 must carry moov");
        assert!(head.windows(4).any(|w| w == b"moof"), "fMP4 must be fragmented");
        // Client disconnect: dropping the response reaps the FFmpeg child quickly.
        drop(response);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !server.live_child_pids().is_empty() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("客户端断开后 FFmpeg 应在 2 秒内被回收");

        // A still-streaming live session must be preempted (killed + reaped) within
        // one second of a new request arriving, for seeks and video switches alike.
        let mut first = client
            .get(format!(
                "{base}/media/live?video_id=test-video&token={token}&start=0&gen=2"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(first.status(), 200);
        let _ = first.chunk().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while server.live_child_pids().is_empty() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("第一个实时流应启动 FFmpeg");
        let first_pid = server.live_child_pids()[0];
        let second = client
            .get(format!(
                "{base}/media/live?video_id=test-video&token={token}&start=60&gen=3"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(second.status(), 200);
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if !server.live_child_pids().contains(&first_pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("旧 FFmpeg 应在 1 秒内被抢占终止");
        drop(first);
        drop(second);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !server.live_child_pids().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("断开后实时流子进程应被回收");
        assert!(!server.live_active());
        server.shutdown.cancel();
    }
}
