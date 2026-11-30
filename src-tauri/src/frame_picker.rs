//! Native Rust port of the user's adaptive frame picker (`frame_picker.py`)
//! plus segment-scoped high-density extraction for Pass 2 detail analysis.

use crate::bitmap_font::{draw_text, fill_rect, measure_text};
use crate::models::{
    BinInfo, DetailExtractionConfig, ExtractionResult, FrameItem, FrameQuality, PickerConfig,
    VideoMeta,
};
use anyhow::{anyhow, Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{Rgb, RgbImage};
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const SAMPLE_W: usize = 256;
const SAMPLE_H: usize = 144;

pub const VIDEO_EXTS: &[&str] = &[
    "mp4", "mov", "m4v", "avi", "mkv", "webm", "mpg", "mpeg", "wmv", "flv", "ts",
];

type PreviewCallback = Arc<dyn Fn(&str) + Send + Sync>;

thread_local! {
    static BLOCKING_TOKEN: RefCell<Option<CancellationToken>> = const { RefCell::new(None) };
    static FRAME_PREVIEW: RefCell<Option<PreviewCallback>> = const { RefCell::new(None) };
}

/// Tokio task locals do not cross spawn_blocking/rayon boundaries. Scope the queue's token
/// explicitly so every FFmpeg/FFprobe process, including a blocked stdout reader, can stop.
pub fn with_cancellation_token<T>(token: CancellationToken, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<CancellationToken>);
    impl Drop for Restore {
        fn drop(&mut self) {
            BLOCKING_TOKEN.with(|slot| slot.replace(self.0.take()));
        }
    }
    let _restore = Restore(BLOCKING_TOKEN.with(|slot| slot.replace(Some(token))));
    work()
}

pub fn with_frame_preview<T>(
    callback: impl Fn(&str) + Send + Sync + 'static,
    work: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<PreviewCallback>);
    impl Drop for Restore {
        fn drop(&mut self) {
            FRAME_PREVIEW.with(|slot| slot.replace(self.0.take()));
        }
    }
    let _restore = Restore(FRAME_PREVIEW.with(|slot| slot.replace(Some(Arc::new(callback)))));
    work()
}

fn blocking_token() -> CancellationToken {
    BLOCKING_TOKEN.with(|slot| slot.borrow().clone().unwrap_or_default())
}

pub(crate) fn check_cancelled() -> Result<()> {
    if blocking_token().is_cancelled() {
        return Err(anyhow!("任务已取消"));
    }
    Ok(())
}

fn preview_frame(path: &str) {
    let callback = FRAME_PREVIEW.with(|slot| slot.borrow().clone());
    if let Some(callback) = callback {
        callback(path);
    }
}

/// A small Command wrapper ensures that no call site accidentally uses an uncancellable
/// output()/status(). The watcher owns the Child handle, not a PID, so it cannot kill an
/// unrelated process after PID reuse. It also drains stderr while raw stdout is read.
pub(crate) struct HiddenCommand(Command);

pub(crate) fn hidden_cmd(program: &str) -> HiddenCommand {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    HiddenCommand(cmd)
}

impl HiddenCommand {
    pub(crate) fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.0.arg(arg);
        self
    }

    pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.0.args(args);
        self
    }

    pub(crate) fn stdout(&mut self, cfg: Stdio) -> &mut Self {
        self.0.stdout(cfg);
        self
    }

    pub(crate) fn stderr(&mut self, cfg: Stdio) -> &mut Self {
        self.0.stderr(cfg);
        self
    }

    pub(crate) fn spawn(&mut self) -> io::Result<WatchedChild> {
        let token = blocking_token();
        if token.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "任务已取消"));
        }
        let mut child = self.0.spawn()?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let inner = Arc::new(Mutex::new(child));
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let watched = inner.clone();
        let stopped = done.clone();
        let watcher = thread::spawn(move || loop {
            let (lock, wake) = &*stopped;
            let finished = lock.lock().unwrap_or_else(|e| e.into_inner());
            if *finished {
                break;
            }
            drop(wake.wait_timeout(finished, Duration::from_millis(20)));
            let mut child = watched.lock().unwrap_or_else(|e| e.into_inner());
            if token.is_cancelled() {
                let _ = child.kill();
                break;
            }
            if !matches!(child.try_wait(), Ok(None)) {
                break;
            }
        });
        Ok(WatchedChild {
            inner,
            stdout,
            stderr,
            done,
            watcher: Some(watcher),
        })
    }

    pub(crate) fn status(&mut self) -> io::Result<ExitStatus> {
        self.spawn()?.wait()
    }

    fn output(&mut self) -> io::Result<Output> {
        self.stdout(Stdio::piped()).stderr(Stdio::piped());
        self.spawn()?.wait_with_output()
    }
}

pub(crate) struct WatchedChild {
    inner: Arc<Mutex<Child>>,
    pub(crate) stdout: Option<ChildStdout>,
    pub(crate) stderr: Option<ChildStderr>,
    done: Arc<(Mutex<bool>, Condvar)>,
    watcher: Option<thread::JoinHandle<()>>,
}

impl WatchedChild {
    pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            if let Some(status) = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait()?
            {
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_with_output(mut self) -> io::Result<Output> {
        let stdout = self.stdout.take();
        let stderr = self.stderr.take();
        thread::scope(|scope| {
            let err_reader = scope.spawn(move || -> io::Result<Vec<u8>> {
                let mut bytes = Vec::new();
                if let Some(mut stderr) = stderr {
                    stderr.read_to_end(&mut bytes)?;
                }
                Ok(bytes)
            });
            let mut bytes = Vec::new();
            if let Some(mut stdout) = stdout {
                stdout.read_to_end(&mut bytes)?;
            }
            let stderr = err_reader
                .join()
                .map_err(|_| io::Error::other("stderr reader panicked"))??;
            Ok(Output {
                status: self.wait()?,
                stdout: bytes,
                stderr,
            })
        })
    }
}

impl Drop for WatchedChild {
    fn drop(&mut self) {
        // Reap even on read/decode errors. Never wait while the cancellation watcher
        // needs the Child mutex: kill first, then notify and join the watcher.
        {
            let mut child = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let (lock, wake) = &*self.done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        wake.notify_all();
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

pub fn resolve_binary(configured: &str, default_name: &str) -> String {
    let trimmed = configured.trim();
    if !trimmed.is_empty() && Path::new(trimmed).exists() {
        return trimmed.to_string();
    }
    if let Ok(found) = which::which(default_name) {
        return found.to_string_lossy().to_string();
    }
    default_name.to_string()
}

pub fn is_video_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
            .unwrap_or(false)
}

pub fn hhmmss(t: f64) -> String {
    let t = t.max(0.0);
    let h = (t / 3600.0).floor() as u64;
    let m = ((t % 3600.0) / 60.0).floor() as u64;
    let s = t % 60.0;
    if h > 0 {
        format!("{:02}:{:02}:{:06.3}", h, m, s)
    } else {
        format!("{:02}:{:06.3}", m, s)
    }
}

pub fn fmt_clock(t: f64) -> String {
    let t = t.max(0.0);
    let h = (t / 3600.0).floor() as u64;
    let m = ((t % 3600.0) / 60.0).floor() as u64;
    let sec = (t % 60.0).floor() as u64;
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m, sec)
    } else {
        format!("{:02}:{:02}", m, sec)
    }
}

fn format_filename_ts(idx: usize, t: f64) -> String {
    let t = t.max(0.0);
    let h = (t / 3600.0).floor() as u64;
    let m = ((t % 3600.0) / 60.0).floor() as u64;
    let s = t % 60.0;
    format!("{:03}_{:02}-{:02}-{:06.3}.jpg", idx, h, m, s)
}

pub fn probe_video(video: &Path, ffprobe_bin: &str) -> Result<VideoMeta> {
    let out = hidden_cmd(ffprobe_bin)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,width,height,r_frame_rate,avg_frame_rate,codec_name,pix_fmt,profile:format=duration,size",
            "-of",
            "json",
        ])
        .arg(video)
        .output()
        .with_context(|| format!("无法执行 ffprobe ({})", ffprobe_bin))?;

    check_cancelled()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("ffprobe 读取失败: {}", stderr.trim()));
    }

    let data: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("解析 ffprobe JSON 失败")?;

    let streams = data
        .get("streams")
        .and_then(|s| s.as_array())
        .ok_or_else(|| anyhow!("视频文件中未找到有效视频流"))?;
    let stream = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|v| v.as_str()) == Some("video"))
        .ok_or_else(|| anyhow!("视频文件中未找到有效视频流"))?;
    let audio_codec = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|v| v.as_str()) == Some("audio"))
        .and_then(|s| s.get("codec_name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let parse_fps = |val: Option<&serde_json::Value>| -> f64 {
        let txt = match val.and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return 0.0,
        };
        if let Some((num, den)) = txt.split_once('/') {
            let n: f64 = num.parse().unwrap_or(0.0);
            let d: f64 = den.parse().unwrap_or(0.0);
            if d > 0.0 {
                n / d
            } else {
                0.0
            }
        } else {
            txt.parse().unwrap_or(0.0)
        }
    };

    let fps = {
        let a = parse_fps(stream.get("avg_frame_rate"));
        if a > 0.0 {
            a
        } else {
            parse_fps(stream.get("r_frame_rate"))
        }
    };

    let fmt = data.get("format");
    let duration = fmt
        .and_then(|f| f.get("duration"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    let size_bytes = fmt
        .and_then(|f| f.get("size"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| fs::metadata(video).ok().map(|m| m.len()))
        .unwrap_or(0);

    Ok(VideoMeta {
        pix_fmt: stream
            .get("pix_fmt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        profile: stream
            .get("profile")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        audio_codec,
        width: stream.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        height: stream.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        fps: (fps * 10000.0).round() / 10000.0,
        duration: (duration * 1000.0).round() / 1000.0,
        codec: stream
            .get("codec_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        size_mb: ((size_bytes as f64 / 1_048_576.0) * 100.0).round() / 100.0,
    })
}

/// Extract one small JPEG using input-side seek, retrying the first frame for short/sparse GOPs.
/// Each invocation owns its temporary file, so simultaneous backfills cannot install partial JPEGs.
pub fn extract_fast_cover(
    video: &Path,
    dest_jpg: &Path,
    duration_hint: Option<f64>,
    ffmpeg_bin: &str,
) -> Result<()> {
    check_cancelled()?;
    let parent = dest_jpg
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).context("无法创建封面目录")?;
    let tmp = parent.join(format!(".cover-{}.tmp.jpg", uuid::Uuid::new_v4()));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(tmp.clone());
    let seek_sec = match duration_hint.filter(|d| d.is_finite() && *d > 0.0) {
        Some(d) if d < 1.0 => 0.0,
        Some(d) => (d * 0.1).clamp(0.5, 3.0),
        None => 1.0,
    };
    let attempt = |seek: Option<f64>| -> Result<()> {
        let _ = fs::remove_file(&tmp);
        let mut cmd = hidden_cmd(ffmpeg_bin);
        cmd.args(["-v", "error", "-nostdin", "-y"]);
        if let Some(sec) = seek {
            cmd.args(["-ss", &format!("{sec:.3}")]);
        }
        let out = cmd
            .arg("-i")
            .arg(video)
            .args([
                "-frames:v",
                "1",
                "-vf",
                "scale='min(480,iw)':-2",
                "-threads",
                "1",
                "-q:v",
                "5",
            ])
            .arg(&tmp)
            .output()
            .with_context(|| format!("无法启动封面提取 FFmpeg ({ffmpeg_bin})"))?;
        check_cancelled()?;
        if !out.status.success() {
            return Err(anyhow!(
                "FFmpeg 封面提取失败 ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        anyhow::ensure!(
            fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false),
            "FFmpeg 未输出有效封面"
        );
        let (width, height) = image::image_dimensions(&tmp).context("封面 JPEG 无法解码")?;
        anyhow::ensure!(width > 0 && width <= 480 && height > 0, "封面尺寸无效");
        Ok(())
    };
    if let Err(first) = attempt(Some(seek_sec)) {
        check_cancelled()?;
        attempt(None).with_context(|| format!("快速定位提取失败 ({first:#})；首帧回退仍失败"))?;
    }
    check_cancelled()?;
    fs::rename(&tmp, dest_jpg).context("原子安装封面失败")?;
    Ok(())
}

/// Pipe grayscale 256x144 raw frames from ffmpeg.
/// If `range` is Some((start_sec, duration_sec)), only decodes that segment.
fn sample_gray_frames(
    video: &Path,
    ffmpeg_bin: &str,
    sample_fps: f64,
    range: Option<(f64, f64)>,
) -> Result<Vec<Vec<u8>>> {
    let vf = format!(
        "fps={:.4},scale={}:{},format=gray",
        sample_fps, SAMPLE_W, SAMPLE_H
    );
    let mut cmd = hidden_cmd(ffmpeg_bin);
    cmd.args(["-v", "error", "-nostdin"]);
    if let Some((start_s, dur_s)) = range {
        cmd.args(["-ss", &format!("{:.3}", start_s.max(0.0))]);
        cmd.args(["-t", &format!("{:.3}", dur_s.max(0.2))]);
    }
    cmd.arg("-i")
        .arg(video)
        .args(["-vf", &vf, "-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("无法启动 ffmpeg ({})", ffmpeg_bin))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("无法读取 ffmpeg stdout"))?;
    let stderr = child.stderr.take();
    let err_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_end(&mut bytes);
        }
        bytes
    });

    let frame_bytes = SAMPLE_W * SAMPLE_H;
    let mut frames: Vec<Vec<u8>> = Vec::new();

    loop {
        check_cancelled()?;
        let mut buf = vec![0u8; frame_bytes];
        let mut read_total = 0;
        while read_total < frame_bytes {
            match stdout.read(&mut buf[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) => return Err(anyhow!("读取 ffmpeg 采样流失败: {}", e)),
            }
        }
        if read_total < frame_bytes {
            break;
        }
        frames.push(buf);
    }

    let status = child.wait()?;
    let stderr = err_reader.join().unwrap_or_default();
    check_cancelled()?;
    if !status.success() || frames.is_empty() {
        let err = String::from_utf8_lossy(&stderr);
        return Err(anyhow!("采样失败 ({}): {}", status, err.trim()));
    }

    Ok(frames)
}

fn percentile_f32(values: &[f32], pct: f64) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pos = (pct.clamp(0.0, 100.0) / 100.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = (pos - lo as f64) as f32;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

fn diff_scores(samples: &[Vec<u8>]) -> Vec<f32> {
    let n = samples.len();
    if n < 2 {
        return vec![0.0; n];
    }

    let gh = SAMPLE_H / 8;
    let gw = SAMPLE_W / 8;

    let raw: Vec<f32> = (1..n)
        .into_par_iter()
        .map(|i| {
            let prev = &samples[i - 1];
            let curr = &samples[i];
            let mut total_sum: u64 = 0;
            let mut max_block_sum: u32 = 0;

            for by in 0..gh {
                let y0 = by * 8;
                for bx in 0..gw {
                    let x0 = bx * 8;
                    let mut bsum: u32 = 0;
                    for dy in 0..8 {
                        let row_off = (y0 + dy) * SAMPLE_W + x0;
                        for dx in 0..8 {
                            let idx = row_off + dx;
                            bsum += (curr[idx] as i32 - prev[idx] as i32).unsigned_abs();
                        }
                    }
                    total_sum += bsum as u64;
                    if bsum > max_block_sum {
                        max_block_sum = bsum;
                    }
                }
            }

            let global_diff = total_sum as f32 / (SAMPLE_W * SAMPLE_H) as f32;
            let block_diff = max_block_sum as f32 / 64.0;
            global_diff.max(block_diff * 0.5)
        })
        .collect();

    let mut scale = percentile_f32(&raw, 99.0);
    if scale <= 1e-6 {
        scale = raw.iter().copied().fold(0.0f32, f32::max);
        if scale <= 1e-6 {
            scale = 1.0;
        }
    }

    let mut out = vec![0.0f32; n];
    for (i, v) in raw.into_iter().enumerate() {
        out[i + 1] = (v / scale).clamp(0.0, 1.0);
    }
    out
}

fn smooth1d(x: &[f32], k: usize) -> Vec<f32> {
    if k <= 1 || x.len() < 3 {
        return x.to_vec();
    }
    let pad = k / 2;
    let n = x.len();
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        let mut sum = 0.0f32;
        for d in 0..k {
            let idx = (i + d).saturating_sub(pad).min(n - 1);
            sum += x[idx];
        }
        out[i] = sum / k as f32;
    }
    out
}

#[derive(Debug, Clone)]
struct Bin {
    idx: usize,
    t0: f64,
    t1: f64,
    s0: usize,
    s1: usize,
    score: f64,
    kind: String,
    quota: usize,
}

fn make_bins(duration: f64, sample_fps: f64, score: &[f32], bin_sec: f64) -> Vec<Bin> {
    let n_samples = score.len();
    let n_bins = (duration / bin_sec).ceil().max(1.0) as usize;
    let mut bins = Vec::with_capacity(n_bins);

    for i in 0..n_bins {
        let t0 = i as f64 * bin_sec;
        let t1 = duration.min((i + 1) as f64 * bin_sec);
        let s0 = (t0 * sample_fps).round() as usize;
        let s1 = n_samples.min((t1 * sample_fps).round() as usize);
        if s1 <= s0 {
            continue;
        }
        let seg = &score[s0..s1];
        if seg.is_empty() {
            continue;
        }
        let inner = if seg.len() > 2 { &seg[1..] } else { seg };
        let mean = inner.iter().copied().sum::<f32>() / inner.len() as f32;
        let p90 = percentile_f32(inner, 90.0);
        let b_score = (0.6 * mean + 0.4 * p90) as f64;
        bins.push(Bin {
            idx: bins.len(),
            t0,
            t1,
            s0,
            s1,
            score: b_score,
            kind: "normal".to_string(),
            quota: 1,
        });
    }
    bins
}

fn classify_bins(bins: &mut [Bin]) {
    if bins.is_empty() {
        return;
    }
    let scores: Vec<f32> = bins.iter().map(|b| b.score as f32).collect();
    let max_s = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let min_s = scores.iter().copied().fold(f32::INFINITY, f32::min);
    if (max_s - min_s) < 1e-6 {
        for b in bins.iter_mut() {
            b.kind = "normal".to_string();
        }
        return;
    }

    let hi = percentile_f32(&scores, 75.0).max(0.05) as f64;
    let lo = percentile_f32(&scores, 35.0) as f64;

    for b in bins.iter_mut() {
        if b.score >= hi && b.score > 0.05 {
            b.kind = "hot".to_string();
        } else if b.score <= lo {
            b.kind = "cold".to_string();
        } else {
            b.kind = "normal".to_string();
        }
    }
}

fn allocate_bins(bins: &mut [Bin], budget: usize, max_share: f64) {
    if bins.is_empty() {
        return;
    }
    for b in bins.iter_mut() {
        b.quota = 0;
    }
    if budget == 0 {
        return;
    }

    if budget < bins.len() {
        let mut order: Vec<usize> = (0..bins.len()).collect();
        order.sort_by(|&a, &b| {
            bins[b]
                .score
                .partial_cmp(&bins[a].score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for i in order.into_iter().take(budget) {
            bins[i].quota = 1;
        }
        return;
    }

    for b in bins.iter_mut() {
        b.quota = 1;
    }
    let remaining = budget - bins.len();
    if remaining == 0 {
        return;
    }

    let mut weights: Vec<f64> = bins.iter().map(|b| b.score.max(1e-4).powf(1.3)).collect();
    let w_sum: f64 = weights.iter().sum();
    if w_sum > 0.0 {
        for w in &mut weights {
            *w /= w_sum;
        }
    }

    let cap = ((budget as f64 * max_share).round() as usize).max(1);
    let targets: Vec<f64> = weights.iter().map(|w| w * budget as f64).collect();
    let mut q = vec![1usize; bins.len()];

    for _ in 0..remaining {
        let mut best_idx = None;
        let mut best_deficit = -1e17f64;
        for i in 0..bins.len() {
            if q[i] >= cap {
                continue;
            }
            let d = targets[i] - q[i] as f64;
            if d > best_deficit {
                best_deficit = d;
                best_idx = Some(i);
            }
        }
        if let Some(i) = best_idx {
            q[i] += 1;
        } else {
            break;
        }
    }

    for (b, quota) in bins.iter_mut().zip(q.into_iter()) {
        b.quota = quota;
    }
}

fn pick_in_bin(
    s0: usize,
    s1: usize,
    quota: usize,
    score: &[f32],
    sample_fps: f64,
    settle_s: f64,
    settle_ratio: f64,
) -> Vec<usize> {
    if s1 <= s0 {
        return Vec::new();
    }
    let k = quota.max(1);
    let n = s1 - s0;
    if k >= n {
        return (s0..s1).collect();
    }

    let settle_n = (settle_s * sample_fps).round().max(0.0) as usize;
    let mut out: Vec<usize> = Vec::with_capacity(k);

    for i in 0..k {
        let a = (s0 as f64 + (i as f64) * (n as f64) / (k as f64)).round() as usize;
        let b = (s0 as f64 + ((i + 1) as f64) * (n as f64) / (k as f64)).round() as usize;
        if b <= a {
            continue;
        }
        let aa = if (b - a) > 4 { a + 1 } else { a };
        let seg = if aa < b { &score[aa..b] } else { &score[a..b] };
        if seg.is_empty() {
            continue;
        }
        let base_a = if aa < b { aa } else { a };
        let mut peak_rel = 0usize;
        let mut peak_val = seg[0];
        for (idx, &v) in seg.iter().enumerate() {
            if v > peak_val {
                peak_val = v;
                peak_rel = idx;
            }
        }
        let p = base_a + peak_rel;
        let mut cand = p;
        for step in 1..=settle_n {
            let j = p + step;
            if j >= b {
                break;
            }
            if (score[j] as f64) < (peak_val as f64) * settle_ratio {
                cand = j;
                break;
            }
        }

        if let Some(&last) = out.last() {
            if cand <= last {
                cand = last + 1;
            }
        }
        if cand >= s1 {
            cand = s1 - 1;
        }
        if out.last().map(|&last| cand > last).unwrap_or(true) {
            out.push(cand);
        }
    }

    out.sort_unstable();
    out.dedup();
    out
}

pub fn extract_single_frame(video: &Path, ffmpeg_bin: &str, t: f64, out: &Path) -> bool {
    let status = hidden_cmd(ffmpeg_bin)
        .args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-ss",
            &format!("{:.3}", t.max(0.0)),
            "-i",
        ])
        .arg(video)
        .args(["-frames:v", "1", "-q:v", "2"])
        .arg(out)
        .status();

    match status {
        Ok(s) => {
            s.success() && out.exists() && fs::metadata(out).map(|m| m.len() > 0).unwrap_or(false)
        }
        Err(_) => false,
    }
}

fn evaluate_quality_and_fp(path: &Path) -> (FrameQuality, Option<Vec<f32>>) {
    let img = match image::open(path) {
        Ok(i) => i,
        Err(_) => {
            return (
                FrameQuality {
                    sharpness: 0.0,
                    luma: 0.0,
                    contrast: 0.0,
                    entropy: 0.0,
                },
                None,
            )
        }
    };

    let gray = img.to_luma8();
    let (w, h) = gray.dimensions();
    let resized = if w > 512 {
        let nh = ((h as f64 * 512.0 / w as f64) as u32).max(1);
        image::imageops::resize(&gray, 512, nh, FilterType::Triangle)
    } else {
        gray.clone()
    };

    let rw = resized.width() as usize;
    let rh = resized.height() as usize;
    let raw = resized.as_raw();

    // Luma mean, std dev (contrast), histogram entropy
    let n = (rw * rh).max(1) as f64;
    let mut sum = 0.0f64;
    let mut hist = [0u64; 64];
    for &p in raw {
        sum += p as f64;
        hist[(p as usize) / 4] += 1;
    }
    let mean = sum / n;
    let mut var_sum = 0.0f64;
    for &p in raw {
        let d = p as f64 - mean;
        var_sum += d * d;
    }
    let contrast = (var_sum / n).sqrt();

    let mut entropy = 0.0f64;
    for &c in &hist {
        if c > 0 {
            let p = c as f64 / n;
            entropy -= p * p.log2();
        }
    }

    // Laplacian variance
    let sharpness = if rw > 2 && rh > 2 {
        let count = ((rw - 2) * (rh - 2)) as f64;
        let mut lsum = 0.0f64;
        let mut lsq = 0.0f64;
        for y in 1..(rh - 1) {
            let row = y * rw;
            for x in 1..(rw - 1) {
                let c = raw[row + x] as f64;
                let lap = -4.0 * c
                    + raw[(y - 1) * rw + x] as f64
                    + raw[(y + 1) * rw + x] as f64
                    + raw[row + x - 1] as f64
                    + raw[row + x + 1] as f64;
                lsum += lap;
                lsq += lap * lap;
            }
        }
        let lmean = lsum / count;
        (lsq / count - lmean * lmean).max(0.0)
    } else {
        0.0
    };

    // 24x24 normalized grayscale fingerprint
    let small = image::imageops::resize(&gray, 24, 24, FilterType::Triangle);
    let fp_raw = small.as_raw();
    let fp_mean = fp_raw.iter().map(|&v| v as f32).sum::<f32>() / fp_raw.len() as f32;
    let mut vec: Vec<f32> = fp_raw.iter().map(|&v| v as f32 - fp_mean).collect();
    let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    let fp = if norm > 1e-6 {
        for v in &mut vec {
            *v /= norm;
        }
        Some(vec)
    } else {
        None
    };

    (
        FrameQuality {
            sharpness: (sharpness * 100.0).round() / 100.0,
            luma: (mean * 100.0).round() / 100.0,
            contrast: (contrast * 100.0).round() / 100.0,
            entropy: (entropy * 1000.0).round() / 1000.0,
        },
        fp,
    )
}

fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

fn quality_check(q: &FrameQuality, cfg: &PickerConfig) -> (bool, String) {
    if q.luma < cfg.min_luma {
        return (false, "过暗".into());
    }
    if q.luma > cfg.max_luma {
        return (false, "过曝".into());
    }
    if q.contrast < cfg.min_contrast {
        return (false, "画面过平".into());
    }
    if q.sharpness < cfg.min_sharpness {
        return (false, "模糊".into());
    }
    (true, String::new())
}

fn save_jpeg(img: &RgbImage, out: &Path, quality: u8) -> Result<()> {
    let mut file = fs::File::create(out)?;
    let mut enc = JpegEncoder::new_with_quality(&mut file, quality.clamp(10, 100));
    enc.encode_image(img)?;
    Ok(())
}

/// Compose frames into 1 or more contact sheet JPEGs (each up to cols * max_rows tiles).
pub fn compose_contact_sheets(
    items: &[FrameItem],
    out_dir: &Path,
    base_name: &str,
    cols: usize,
    max_rows: usize,
    cell_w: u32,
    duration: f64,
    quality: u8,
) -> Result<Vec<String>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let cols = cols.clamp(1, 6);
    let max_rows = max_rows.clamp(1, 8);
    let per_sheet = cols * max_rows;
    let mut sheet_paths = Vec::new();

    for (chunk_idx, chunk) in items.chunks(per_sheet).enumerate() {
        check_cancelled()?;
        let thumbs: Vec<(&FrameItem, RgbImage)> = chunk
            .par_iter()
            .filter_map(|it| {
                let im = image::open(&it.path).ok()?.to_rgb8();
                let (iw, ih) = im.dimensions();
                if iw == 0 || ih == 0 {
                    return None;
                }
                let ch = ((ih as f64 * cell_w as f64 / iw as f64) as u32).max(1);
                let resized = image::imageops::resize(&im, cell_w, ch, FilterType::Lanczos3);
                Some((it, resized))
            })
            .collect();

        if thumbs.is_empty() {
            continue;
        }

        let cell_h = thumbs
            .iter()
            .map(|(_, im)| im.height())
            .max()
            .unwrap_or(270);
        let label_h: u32 = 34;
        let rows = (thumbs.len() as f64 / cols as f64).ceil() as u32;
        let actual_cols = (thumbs.len().min(cols)) as u32;
        let w = actual_cols * cell_w;
        let h = rows * (cell_h + label_h);

        let mut sheet = RgbImage::from_pixel(w, h, Rgb([18, 18, 22]));

        for (i, (it, thumb)) in thumbs.iter().enumerate() {
            check_cancelled()?;
            let r = (i / cols) as u32;
            let c = (i % cols) as u32;
            let x = c * cell_w;
            let y = r * (cell_h + label_h);

            // Copy thumbnail pixels
            let tw = thumb.width().min(cell_w);
            let th = thumb.height().min(cell_h);
            for py in 0..th {
                for px in 0..tw {
                    sheet.put_pixel(x + px, y + py, *thumb.get_pixel(px, py));
                }
            }

            // Top-left yellow-on-black timestamp badge: MM:SS / TOTAL
            if duration > 0.0 {
                let stamp = format!("{} / {}", fmt_clock(it.timestamp), fmt_clock(duration));
                let scale = if cell_w >= 560 { 3 } else { 2 };
                let (stw, sth) = measure_text(&stamp, scale);
                fill_rect(&mut sheet, x + 6, y + 6, stw + 12, sth + 10, Rgb([0, 0, 0]));
                draw_text(
                    &mut sheet,
                    x + 12,
                    y + 11,
                    &stamp,
                    scale,
                    Rgb([255, 235, 90]),
                );
            }

            // Bottom strip label: #01  00:12.500  HOT
            let kind_tag = it.kind.to_ascii_uppercase();
            let label = format!("#{:02}  {}  {}", it.index, it.timecode, kind_tag);
            let label_color = match it.kind.as_str() {
                "hot" => Rgb([252, 165, 165]),
                "cold" => Rgb([147, 197, 253]),
                _ => Rgb([236, 239, 244]),
            };
            draw_text(&mut sheet, x + 8, y + cell_h + 10, &label, 2, label_color);
        }

        let name = if chunk_idx == 0 {
            format!("{}.jpg", base_name)
        } else {
            format!("{}_{:02}.jpg", base_name, chunk_idx + 1)
        };
        let out_path = out_dir.join(name);
        save_jpeg(&sheet, &out_path, quality)?;
        sheet_paths.push(out_path.to_string_lossy().to_string());
    }

    Ok(sheet_paths)
}

#[derive(Clone)]
struct Cand {
    id: usize,
    bin_idx: usize,
    bin_score: f64,
    kind: String,
    timestamp: f64,
    path: PathBuf,
    score: f64,
    quality: FrameQuality,
    fp: Option<Vec<f32>>,
    note: String,
    passes: bool,
}

fn save_rejected_thumbnails(cands: &[Cand], out_dir: &Path) -> Result<Vec<FrameItem>> {
    check_cancelled()?;
    fs::create_dir_all(out_dir)?;
    for entry in fs::read_dir(out_dir)?.flatten() {
        if entry.path().extension().and_then(|ext| ext.to_str()) == Some("jpg") {
            fs::remove_file(entry.path())?;
        }
    }
    let rejected: Vec<_> = cands.iter().filter(|cand| !cand.passes).collect();
    let mut chosen = Vec::new();
    let mut reasons = HashSet::new();
    // First represent each rejection reason, then sample the remaining timeline evenly.
    for cand in &rejected {
        if reasons.insert(cand.note.as_str()) {
            chosen.push(*cand);
        }
    }
    let remaining: Vec<_> = rejected
        .into_iter()
        .filter(|cand| !chosen.iter().any(|selected| selected.id == cand.id))
        .collect();
    let count = (12usize.saturating_sub(chosen.len())).min(remaining.len());
    for idx in 0..count {
        chosen.push(remaining[idx * remaining.len() / count]);
    }
    chosen.truncate(12);
    chosen.sort_by(|a, b| a.timestamp.total_cmp(&b.timestamp));
    let mut items = Vec::with_capacity(chosen.len());
    for (idx, cand) in chosen.into_iter().enumerate() {
        check_cancelled()?;
        let filename = format_filename_ts(idx + 1, cand.timestamp);
        let path = out_dir.join(&filename);
        let thumb = image::open(&cand.path)?.thumbnail(320, 180).to_rgb8();
        save_jpeg(&thumb, &path, 78)?;
        items.push(FrameItem {
            index: idx + 1,
            timestamp: (cand.timestamp * 1000.0).round() / 1000.0,
            timecode: hhmmss(cand.timestamp),
            path: path.to_string_lossy().to_string(),
            filename,
            score: cand.score,
            bin_score: cand.bin_score,
            kind: "rejected".into(),
            quality: cand.quality.clone(),
            note: cand.note.clone(),
        });
    }
    Ok(items)
}

/// Pass 1: Full-video adaptive frame extraction + overview contact sheet(s)
pub fn run_overview_extraction<F>(
    video: &Path,
    out_dir: &Path,
    cfg: &PickerConfig,
    ffmpeg_bin: &str,
    ffprobe_bin: &str,
    mut on_log: F,
) -> Result<(VideoMeta, ExtractionResult)>
where
    F: FnMut(f32, &str),
{
    let t_start = Instant::now();
    check_cancelled()?;
    on_log(0.05, "正在读取视频元数据 (ffprobe)...");
    let meta = probe_video(video, ffprobe_bin)?;
    if meta.duration <= 0.0 {
        return Err(anyhow!("视频时长无效 (<= 0)"));
    }

    let duration = meta.duration;
    let mut sample_fps = if cfg.sample_fps <= 0.0 {
        5.0
    } else {
        cfg.sample_fps
    };
    if duration * sample_fps > cfg.max_samples as f64 {
        sample_fps = (cfg.max_samples as f64 / duration).max(0.2);
        on_log(
            0.08,
            &format!("视频较长，采样率自动调整为 {:.2} fps", sample_fps),
        );
    }

    let mode = cfg.mode.as_str();
    let mut budget = match mode {
        "custom" => cfg.custom_budget.unwrap_or(25).max(1),
        "precise" => ((duration * 2.0).round() as usize).max(1),
        _ => (duration.round() as usize).max(1),
    };
    if mode != "custom" && cfg.max_budget_cap > 0 && budget > cfg.max_budget_cap {
        budget = cfg.max_budget_cap;
        on_log(0.10, &format!("自动预算触发上限保护，调整为 {} 帧", budget));
    }

    on_log(
        0.12,
        &format!(
            "时长 {:.1}s / {}x{} / 模式 {} / 预算 {} 帧 / 采样 {:.2}fps",
            duration, meta.width, meta.height, mode, budget, sample_fps
        ),
    );

    let samples = sample_gray_frames(video, ffmpeg_bin, sample_fps, None)?;
    on_log(
        0.35,
        &format!(
            "已采样 {} 帧，正在计算全局 + 8x8 分块变化分...",
            samples.len()
        ),
    );

    let raw_scores = diff_scores(&samples);
    check_cancelled()?;
    let score = smooth1d(&raw_scores, 3);

    let mut bin_sec = if cfg.bin_sec <= 0.0 {
        (duration / 40.0).clamp(4.0, 30.0)
    } else {
        cfg.bin_sec
    };
    let n_planned = (duration / bin_sec).ceil() as usize;
    if n_planned > budget {
        bin_sec = duration / budget as f64;
        on_log(
            0.40,
            &format!(
                "预算 {} < 计划分桶 {}，桶长自动放宽至 {:.1}s 以保证全程覆盖",
                budget, n_planned, bin_sec
            ),
        );
    }

    let mut bins = make_bins(duration, sample_fps, &score, bin_sec);
    classify_bins(&mut bins);
    allocate_bins(&mut bins, budget, cfg.max_share);

    let hot_bins = bins.iter().filter(|b| b.kind == "hot").count();
    let cold_bins = bins.iter().filter(|b| b.kind == "cold").count();
    on_log(
        0.45,
        &format!(
            "分桶完成：共 {} 桶（热 {} / 冷 {}），准备抽取候选帧...",
            bins.len(),
            hot_bins,
            cold_bins
        ),
    );

    let mut cand_specs: Vec<(usize, usize)> = Vec::new();
    for b in &bins {
        check_cancelled()?;
        if b.quota == 0 {
            continue;
        }
        let want = ((b.quota as f64 * cfg.oversample).ceil() as usize)
            .min(b.s1.saturating_sub(b.s0))
            .max(1);
        let idxs = pick_in_bin(
            b.s0,
            b.s1,
            want,
            &score,
            sample_fps,
            cfg.settle_s,
            cfg.settle_ratio,
        );
        for si in idxs {
            cand_specs.push((b.idx, si));
        }
    }

    if cand_specs.is_empty() {
        return Err(anyhow!("未选出任何候选帧"));
    }

    fs::create_dir_all(out_dir)?;
    let frames_dir = out_dir.join("frames");
    fs::create_dir_all(&frames_dir)?;
    // Clean previous run's frames
    if let Ok(rd) = fs::read_dir(&frames_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("jpg") {
                let _ = fs::remove_file(p);
            }
        }
    }

    on_log(
        0.52,
        &format!(
            "正在并行抽取 {} 个全分辨率候选帧并评估画质...",
            cand_specs.len()
        ),
    );

    // Bounded parallelism (4 concurrent ffmpeg processes) to avoid thrashing disk.
    // Rayon worker threads must explicitly inherit the calling blocking thread's token.
    let token = blocking_token();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .start_handler(move |_| {
            BLOCKING_TOKEN.with(|slot| slot.replace(Some(token.clone())));
        })
        .build()?;
    let mut cands: Vec<Cand> = pool.install(|| {
        cand_specs
            .par_iter()
            .enumerate()
            .filter_map(|(n, &(b_idx, si))| {
                let b = &bins[b_idx];
                let t = si as f64 / sample_fps;
                let fname = format!("cand_{:05}_{:.3}.jpg", n + 1, t);
                let fpath = frames_dir.join(fname);
                if !extract_single_frame(video, ffmpeg_bin, t, &fpath) {
                    return None;
                }
                let (q, fp) = evaluate_quality_and_fp(&fpath);
                Some(Cand {
                    id: n,
                    bin_idx: b.idx,
                    bin_score: b.score,
                    kind: b.kind.clone(),
                    timestamp: t,
                    path: fpath,
                    score: score[si.min(score.len() - 1)] as f64,
                    quality: q,
                    fp,
                    note: String::new(),
                    passes: true,
                })
            })
            .collect()
    });

    check_cancelled()?;
    if cands.is_empty() {
        return Err(anyhow!("候选帧抽取全部失败"));
    }

    // Quality filtering (absolute + relative sharpness floor)
    let sharps: Vec<f32> = cands.iter().map(|c| c.quality.sharpness as f32).collect();
    let rel_floor = if sharps.len() >= 8 {
        percentile_f32(&sharps, 25.0) as f64 * 0.5
    } else {
        0.0
    };

    let mut kept_ids: Vec<usize> = Vec::new();
    for c in &mut cands {
        let (mut ok, mut reason) = quality_check(&c.quality, cfg);
        if ok && rel_floor > 0.0 && c.quality.sharpness < rel_floor {
            ok = false;
            reason = "相对模糊".into();
        }
        c.passes = ok;
        c.note = reason;
        if ok {
            kept_ids.push(c.id);
        }
    }

    // Keep real thumbnails before candidates are renamed/deleted. Quality rejection
    // remains observational: the existing coverage/top-up algorithm is unchanged.
    let rejected_frames = save_rejected_thumbnails(&cands, &out_dir.join("rejected_frames"))?;
    let cand_map: HashMap<usize, Cand> = cands.iter().cloned().map(|c| (c.id, c)).collect();

    if kept_ids.len() < budget {
        let mut rejected: Vec<&Cand> = cands.iter().filter(|c| !c.passes).collect();
        rejected.sort_by(|a, b| {
            b.bin_score
                .partial_cmp(&a.bin_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for c in rejected {
            if kept_ids.len() >= budget {
                break;
            }
            kept_ids.push(c.id);
        }
    }

    // Optional dedup
    let mut kept: Vec<Cand> = kept_ids
        .into_iter()
        .filter_map(|id| cand_map.get(&id).cloned())
        .collect();
    if cfg.dedup_enabled {
        let before = kept.len();
        let mut deduped = Vec::new();
        let mut fps: Vec<Vec<f32>> = Vec::new();
        for c in kept {
            if let Some(ref v) = c.fp {
                if fps
                    .iter()
                    .any(|k| dot_f32(v, k) as f64 > cfg.dedup_threshold)
                {
                    continue;
                }
                fps.push(v.clone());
            }
            deduped.push(c);
        }
        if deduped.len() != before {
            on_log(
                0.74,
                &format!("视觉去重：{} → {} 帧", before, deduped.len()),
            );
        }
        kept = deduped;
    }

    // Per-bin quota selection
    kept.sort_by(|a, b| {
        b.bin_score
            .partial_cmp(&a.bin_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.timestamp
                    .partial_cmp(&b.timestamp)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let mut per_bin: HashMap<usize, usize> = HashMap::new();
    let mut final_sel: Vec<Cand> = Vec::new();
    for c in kept {
        let quota = bins[c.bin_idx].quota;
        let cnt = per_bin.entry(c.bin_idx).or_insert(0);
        if *cnt >= quota {
            continue;
        }
        *cnt += 1;
        final_sel.push(c);
    }

    // Coverage guarantee
    let mut have_bins: HashSet<usize> = final_sel.iter().map(|c| c.bin_idx).collect();
    let mut used_ids: HashSet<usize> = final_sel.iter().map(|c| c.id).collect();
    let mut fp_sel: Vec<Vec<f32>> = final_sel.iter().filter_map(|c| c.fp.clone()).collect();

    for b in &bins {
        if b.quota == 0 || have_bins.contains(&b.idx) {
            continue;
        }
        let mut pool_cands: Vec<&Cand> = cands
            .iter()
            .filter(|c| c.bin_idx == b.idx && !used_ids.contains(&c.id))
            .collect();
        pool_cands.sort_by(|a, b| {
            b.bin_score
                .partial_cmp(&a.bin_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        for c in pool_cands {
            if cfg.dedup_enabled {
                if let Some(ref v) = c.fp {
                    if fp_sel
                        .iter()
                        .any(|k| dot_f32(v, k) as f64 > cfg.dedup_threshold)
                    {
                        continue;
                    }
                }
            }
            used_ids.insert(c.id);
            if let Some(ref v) = c.fp {
                fp_sel.push(v.clone());
            }
            have_bins.insert(b.idx);
            final_sel.push(c.clone());
            break;
        }
    }

    // Trim if over budget (keep >= 1 per bin)
    if final_sel.len() > budget {
        let mut cnt: HashMap<usize, usize> = HashMap::new();
        for c in &final_sel {
            *cnt.entry(c.bin_idx).or_insert(0) += 1;
        }
        let mut removable: Vec<Cand> = final_sel
            .iter()
            .filter(|c| cnt.get(&c.bin_idx).copied().unwrap_or(0) > 1)
            .cloned()
            .collect();
        removable.sort_by(|a, b| {
            a.bin_score
                .partial_cmp(&b.bin_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    a.score
                        .partial_cmp(&b.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        let mut drop_ids: HashSet<usize> = HashSet::new();
        for c in removable {
            if final_sel.len() - drop_ids.len() <= budget {
                break;
            }
            let e = cnt.entry(c.bin_idx).or_insert(0);
            if *e <= 1 {
                continue;
            }
            drop_ids.insert(c.id);
            *e -= 1;
        }
        final_sel.retain(|c| !drop_ids.contains(&c.id));
    }

    // Top-up if below budget
    if final_sel.len() < budget {
        let used: HashSet<usize> = final_sel.iter().map(|c| c.id).collect();
        let mut rest: Vec<&Cand> = cands.iter().filter(|c| !used.contains(&c.id)).collect();
        rest.sort_by(|a, b| {
            b.passes
                .cmp(&a.passes)
                .then_with(|| {
                    b.bin_score
                        .partial_cmp(&a.bin_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| {
                    a.timestamp
                        .partial_cmp(&b.timestamp)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        for c in rest {
            if final_sel.len() >= budget {
                break;
            }
            if cfg.dedup_enabled {
                if let Some(ref v) = c.fp {
                    if fp_sel
                        .iter()
                        .any(|k| dot_f32(v, k) as f64 > cfg.dedup_threshold)
                    {
                        continue;
                    }
                    fp_sel.push(v.clone());
                }
            }
            final_sel.push(c.clone());
        }
    }

    final_sel.sort_by(|a, b| {
        a.timestamp
            .partial_cmp(&b.timestamp)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // Rename selected frames cleanly & delete unselected candidate files
    let mut keep_paths: HashSet<PathBuf> = HashSet::new();
    let mut items: Vec<FrameItem> = Vec::with_capacity(final_sel.len());

    for (i, mut c) in final_sel.into_iter().enumerate() {
        check_cancelled()?;
        let idx = i + 1;
        let fname = format_filename_ts(idx, c.timestamp);
        let new_path = frames_dir.join(&fname);
        if c.path != new_path && fs::rename(&c.path, &new_path).is_ok() {
            c.path = new_path;
        }
        if let Ok(canon) = fs::canonicalize(&c.path) {
            keep_paths.insert(canon);
        }
        items.push(FrameItem {
            index: idx,
            timestamp: (c.timestamp * 1000.0).round() / 1000.0,
            timecode: hhmmss(c.timestamp),
            path: c.path.to_string_lossy().to_string(),
            filename: c
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or(fname),
            score: (c.score * 10000.0).round() / 10000.0,
            bin_score: (c.bin_score * 10000.0).round() / 10000.0,
            kind: c.kind,
            quality: c.quality,
            note: c.note,
        });
        preview_frame(&items.last().unwrap().path);
    }

    if let Ok(rd) = fs::read_dir(&frames_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                let keep = fs::canonicalize(&p)
                    .map(|cp| keep_paths.contains(&cp))
                    .unwrap_or(false);
                if !keep {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }

    // Compose overview contact sheet(s)
    let sheet_quality = cfg
        .sheet_quality
        .unwrap_or(if mode == "precise" { 100 } else { 70 })
        .clamp(10, 100);
    on_log(
        0.84,
        &format!(
            "正在合成总览大图（{} 帧，{}x{} 网格，质量 {}）...",
            items.len(),
            cfg.sheet_cols,
            cfg.sheet_rows,
            sheet_quality
        ),
    );

    // Remove stale contact sheets
    if let Ok(rd) = fs::read_dir(out_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("contact_sheet") && name.ends_with(".jpg") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let contact_sheets = compose_contact_sheets(
        &items,
        out_dir,
        "contact_sheet",
        cfg.sheet_cols,
        cfg.sheet_rows,
        cfg.sheet_cell_width.clamp(240, 960),
        duration,
        sheet_quality,
    )?;

    let cover_path = out_dir.join("cover.jpg");
    let cover_frame = items
        .iter()
        .find(|frame| frame.note.is_empty())
        .or_else(|| items.first())
        .ok_or_else(|| anyhow!("未选出可生成封面的帧"))?;
    let cover = image::open(&cover_frame.path)?
        .thumbnail(960, 540)
        .to_rgb8();
    save_jpeg(&cover, &cover_path, 88)?;
    check_cancelled()?;
    if contact_sheets.is_empty() {
        return Err(anyhow!("未生成有效总览大图"));
    }

    let bin_infos: Vec<BinInfo> = bins
        .into_iter()
        .map(|b| BinInfo {
            idx: b.idx,
            t0: (b.t0 * 1000.0).round() / 1000.0,
            t1: (b.t1 * 1000.0).round() / 1000.0,
            kind: b.kind,
            score: (b.score * 10000.0).round() / 10000.0,
            quota: b.quota,
        })
        .collect();

    let result = ExtractionResult {
        output_dir: out_dir.to_string_lossy().to_string(),
        budget,
        mode: mode.to_string(),
        sample_fps: (sample_fps * 1000.0).round() / 1000.0,
        bin_sec: (bin_sec * 100.0).round() / 100.0,
        bins: bin_infos,
        frames: items,
        contact_sheets,
        sheet_quality,
        hot_bins,
        cold_bins,
        candidates: cands.len(),
        elapsed_ms: t_start.elapsed().as_millis() as u64,
        rejected_frames,
        cover_path: cover_path.to_string_lossy().to_string(),
    };

    // Persist selected.json for compatibility with external tools
    fs::write(
        out_dir.join("selected.json"),
        serde_json::to_vec_pretty(&result)?,
    )?;

    on_log(
        1.0,
        &format!(
            "抽帧与合成大图完成：{} 帧 / {} 张总览图（耗时 {:.1}s）",
            result.frames.len(),
            result.contact_sheets.len(),
            result.elapsed_ms as f64 / 1000.0
        ),
    );

    Ok((meta, result))
}

/// Pass 2: Targeted high-density adaptive frame extraction for a single detail segment [start_sec, end_sec]
pub fn extract_detail_segment_frames(
    video: &Path,
    seg_out_dir: &Path,
    start_sec: f64,
    end_sec: f64,
    total_duration: f64,
    cfg: &DetailExtractionConfig,
    ffmpeg_bin: &str,
) -> Result<(f64, f64, Vec<FrameItem>, Vec<String>)> {
    check_cancelled()?;
    let padded_start = (start_sec - cfg.padding_sec).max(0.0);
    let padded_end = (end_sec + cfg.padding_sec).min(total_duration.max(end_sec));
    let seg_dur = (padded_end - padded_start).max(0.5);

    let minimum = cfg.min_frames_per_segment.max(2);
    let desired_frames = ((seg_dur * cfg.target_fps).round() as usize)
        .clamp(minimum, cfg.max_frames_per_segment.max(minimum));

    // Sample at high density inside the segment to pick sharpest + most informative change moments
    let sample_fps = (cfg.target_fps * 2.5).clamp(4.0, 10.0);
    let samples = sample_gray_frames(video, ffmpeg_bin, sample_fps, Some((padded_start, seg_dur)))?;
    let raw = diff_scores(&samples);
    let score = smooth1d(&raw, 3);

    // Oversample 1.8x so we can filter out blurry motion frames
    let want = ((desired_frames as f64 * 1.8).ceil() as usize)
        .min(samples.len())
        .max(desired_frames.min(samples.len()));
    let picked_idxs = pick_in_bin(0, samples.len(), want, &score, sample_fps, 0.35, 0.6);

    fs::create_dir_all(seg_out_dir)?;
    if let Ok(rd) = fs::read_dir(seg_out_dir) {
        for entry in rd.flatten() {
            if entry.path().extension().and_then(|e| e.to_str()) == Some("jpg") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let token = blocking_token();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .start_handler(move |_| {
            BLOCKING_TOKEN.with(|slot| slot.replace(Some(token.clone())));
        })
        .build()?;
    let mut cands: Vec<(usize, f64, f64, PathBuf, FrameQuality)> = pool.install(|| {
        picked_idxs
            .par_iter()
            .enumerate()
            .filter_map(|(i, &si)| {
                let abs_t = (padded_start + si as f64 / sample_fps).min(total_duration);
                let tmp = seg_out_dir.join(format!("dcand_{:03}_{:.3}.jpg", i + 1, abs_t));
                if !extract_single_frame(video, ffmpeg_bin, abs_t, &tmp) {
                    return None;
                }
                let (q, _) = evaluate_quality_and_fp(&tmp);
                Some((i, abs_t, score[si.min(score.len() - 1)] as f64, tmp, q))
            })
            .collect()
    });

    check_cancelled()?;
    if cands.is_empty() {
        return Err(anyhow!(
            "片段 {:.1}s~{:.1}s 二次抽帧失败",
            padded_start,
            padded_end
        ));
    }

    // Divide segment into `desired_frames` chronological slots and keep the sharpest candidate per slot
    cands.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut selected = Vec::new();
    if cands.len() <= desired_frames {
        selected = cands;
    } else {
        for slot in 0..desired_frames {
            let lo = slot * cands.len() / desired_frames;
            let hi = ((slot + 1) * cands.len() / desired_frames)
                .max(lo + 1)
                .min(cands.len());
            if let Some(best) = cands[lo..hi]
                .iter()
                .max_by(|a, b| {
                    a.4.sharpness
                        .partial_cmp(&b.4.sharpness)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .cloned()
            {
                selected.push(best);
            }
        }
    }

    let mut keep_paths: HashSet<PathBuf> = HashSet::new();
    let mut items = Vec::with_capacity(selected.len());
    for (i, (_, abs_t, sc, old_path, q)) in selected.into_iter().enumerate() {
        check_cancelled()?;
        let idx = i + 1;
        let fname = format_filename_ts(idx, abs_t);
        let new_path = seg_out_dir.join(&fname);
        let final_path = if old_path != new_path && fs::rename(&old_path, &new_path).is_ok() {
            new_path
        } else {
            old_path
        };
        if let Ok(canon) = fs::canonicalize(&final_path) {
            keep_paths.insert(canon);
        }
        items.push(FrameItem {
            index: idx,
            timestamp: (abs_t * 1000.0).round() / 1000.0,
            timecode: hhmmss(abs_t),
            path: final_path.to_string_lossy().to_string(),
            filename: fname,
            score: (sc * 10000.0).round() / 10000.0,
            bin_score: (sc * 10000.0).round() / 10000.0,
            kind: "detail".to_string(),
            quality: q,
            note: String::new(),
        });
        preview_frame(&items.last().unwrap().path);
    }

    if let Ok(rd) = fs::read_dir(seg_out_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                let keep = fs::canonicalize(&p)
                    .map(|cp| keep_paths.contains(&cp))
                    .unwrap_or(false);
                if !keep {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }

    // Compose high-res detail contact sheet(s)
    let sheets = compose_contact_sheets(
        &items,
        seg_out_dir,
        "detail_sheet",
        cfg.detail_sheet_cols.clamp(1, 5),
        4,
        cfg.detail_sheet_cell_width.clamp(360, 1024),
        total_duration,
        cfg.detail_jpeg_quality.clamp(50, 100),
    )?;

    Ok((padded_start, padded_end, items, sheets))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_diff_scores_and_binning() {
        // Synthetic 20 frames: static -> burst -> static
        let mut samples = Vec::new();
        for i in 0..20 {
            let val = if (8..13).contains(&i) {
                ((i * 47) % 255) as u8
            } else {
                20u8
            };
            samples.push(vec![val; SAMPLE_W * SAMPLE_H]);
        }
        let raw = diff_scores(&samples);
        assert_eq!(raw.len(), 20);
        assert_eq!(raw[0], 0.0);
        assert!(raw[8] > 0.4);
        assert!(raw[11] > 0.8);
        assert_eq!(raw[3], 0.0);
        let sm = smooth1d(&raw, 3);
        let mut bins = make_bins(10.0, 2.0, &sm, 2.5);
        assert_eq!(bins.len(), 4);
        classify_bins(&mut bins);
        allocate_bins(&mut bins, 8, 0.5);
        let total_q: usize = bins.iter().map(|b| b.quota).sum();
        assert_eq!(total_q, 8);
    }

    #[test]
    fn test_cancellation_interrupts_blocking_ffmpeg_stdout() {
        let ffmpeg = resolve_binary("", "ffmpeg");
        let token = CancellationToken::new();
        let worker_token = token.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            with_cancellation_token(worker_token, || {
                // fps=0.001 buffers for ~1000 seconds: the read below is genuinely blocked.
                let mut command = hidden_cmd(&ffmpeg);
                command
                    .args([
                        "-v",
                        "error",
                        "-nostdin",
                        "-re",
                        "-f",
                        "lavfi",
                        "-i",
                        "color=s=256x144:r=1",
                        "-vf",
                        "fps=0.001",
                        "-f",
                        "rawvideo",
                        "-pix_fmt",
                        "gray",
                        "-",
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                let mut child = command
                    .spawn()
                    .expect("FFmpeg must be installed for cancellation acceptance");
                let mut stdout = child.stdout.take().unwrap();
                started_tx.send(()).unwrap();
                let mut bytes = [0u8; SAMPLE_W * SAMPLE_H];
                let read = stdout.read_exact(&mut bytes);
                let status = child.wait().unwrap();
                done_tx
                    .send((read.is_err(), !status.success(), check_cancelled().is_err()))
                    .unwrap();
            })
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Let the OS enter the blocking pipe read before cancellation.
        thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        token.cancel();
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            (true, true, true)
        );
        worker.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn real_ffmpeg_fast_cover_and_seek_fallback() {
        let root = std::env::temp_dir().join(format!("videoscan-cover-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let ffmpeg = resolve_binary("", "ffmpeg");
        let ffprobe = resolve_binary("", "ffprobe");
        let source = root.join("two-seconds.mp4");
        let out = hidden_cmd(&ffmpeg)
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=640x360:r=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=44100",
                "-t",
                "2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&source)
            .output()
            .expect("真实 FFmpeg 是封面验收测试的必要依赖");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let meta = probe_video(&source, &ffprobe).unwrap();
        assert_eq!(meta.codec, "h264");
        assert_eq!(meta.pix_fmt, "yuv420p");
        assert_eq!(meta.audio_codec, "aac");
        assert!(!meta.profile.is_empty());
        for (name, hint) in [
            ("cover.jpg", Some(2.0)),
            ("fallback.jpg", Some(120.0)),
            ("short.jpg", Some(0.25)),
        ] {
            let dest = root.join(name);
            extract_fast_cover(&source, &dest, hint, &ffmpeg).unwrap();
            let (width, height) = image::image_dimensions(&dest).unwrap();
            assert!(width > 0 && width <= 480 && height > 0);
            assert!(fs::metadata(dest).unwrap().len() > 0);
        }
        assert!(!fs::read_dir(&root).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".tmp.")));
    }

    #[test]
    fn test_timecode_formatting() {
        assert_eq!(fmt_clock(65.0), "01:05");
        assert_eq!(fmt_clock(3665.0), "1:01:05");
        assert_eq!(hhmmss(12.5), "00:12.500");
    }
}
