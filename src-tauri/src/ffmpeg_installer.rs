//! Native FFmpeg discovery, mirror probing and streamed ZIP installation.
use crate::models::{AppSettings, ToolStatus};
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

pub fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegMirror {
    pub id: String,
    pub name: String,
    pub url: String,
    pub region: String,
    pub description: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorProbeResult {
    pub id: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub status_code: Option<u16>,
    pub error: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub speed_bps: f64,
    pub message: String,
}

pub fn mirrors(custom: Option<&str>) -> Vec<FfmpegMirror> {
    let tail="https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";
    let mut list = vec![
        FfmpegMirror {
            id: "gh-proxy-btbn".into(),
            name: "gh-proxy.com 国内加速源".into(),
            url: format!("https://gh-proxy.com/{tail}"),
            region: "cn".into(),
            description: "BtbN Windows x64".into(),
        },
        FfmpegMirror {
            id: "gyan-official".into(),
            name: "Gyan.dev 官方直连".into(),
            url: "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip".into(),
            region: "global".into(),
            description: "Windows essentials".into(),
        },
        FfmpegMirror {
            id: "ghproxy-net-btbn".into(),
            name: "ghproxy.net 备用源".into(),
            url: format!("https://ghproxy.net/{tail}"),
            region: "cn".into(),
            description: "BtbN 备用".into(),
        },
        FfmpegMirror {
            id: "github-btbn-direct".into(),
            name: "GitHub BtbN 官方".into(),
            url: tail.into(),
            region: "global".into(),
            description: "BtbN 官方发布".into(),
        },
    ];
    if let Some(url) = custom.filter(|s| !s.trim().is_empty()) {
        list.push(FfmpegMirror {
            id: "custom".into(),
            name: "自定义镜像".into(),
            url: url.trim().into(),
            region: "custom".into(),
            description: String::new(),
        });
    }
    list
}

pub fn binary_version(path: &Path) -> Result<String> {
    let out = hidden_command(path)
        .args(["-version"])
        .output()
        .with_context(|| format!("无法运行 {}", path.display()))?;
    if !out.status.success() {
        bail!("组件版本校验失败: {}", path.display());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string())
}

pub fn discover(configured: &str, data_dir: &Path, name: &str) -> Option<(PathBuf, String)> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.into()
    };
    let mut candidates = Vec::new();
    if !configured.trim().is_empty() {
        candidates.push(PathBuf::from(configured));
    }
    candidates.push(data_dir.join("bin").join(exe));
    if let Ok(p) = which::which(name) {
        candidates.push(p);
    }
    candidates
        .into_iter()
        .find_map(|p| binary_version(&p).ok().map(|v| (p, v)))
}

pub fn tool_status(settings: &AppSettings, data_dir: &Path) -> ToolStatus {
    let ff = discover(&settings.ffmpeg_path, data_dir, "ffmpeg");
    let fp = discover(&settings.ffprobe_path, data_dir, "ffprobe");
    // Serialize through the shared contract so old records remain compatible with added fields.
    serde_json::from_value(serde_json::json!({
        "ffmpegFound":ff.is_some(),"ffmpegPath":ff.as_ref().map(|x|x.0.to_string_lossy().to_string()).unwrap_or_default(),
        "ffmpegVersion":ff.map(|x|x.1).unwrap_or_default(),
        "ffprobeFound":fp.is_some(),"ffprobePath":fp.as_ref().map(|x|x.0.to_string_lossy().to_string()).unwrap_or_default(),
        "ffprobeVersion":fp.map(|x|x.1).unwrap_or_default(),"workspaceDir":settings.workspace_dir,"dataDir":data_dir.to_string_lossy()
    })).expect("ToolStatus contract")
}

pub async fn probe_mirrors(custom: Option<&str>) -> Vec<MirrorProbeResult> {
    let futures = mirrors(custom).into_iter().map(|m| async move {
        let start = Instant::now();
        let request = async {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(8))
                .build()?;
            let r = client
                .get(&m.url)
                .header(reqwest::header::RANGE, "bytes=0-1024")
                .send()
                .await?;
            Ok::<_, reqwest::Error>(r.status())
        }
        .await;
        match request {
            Ok(status) => MirrorProbeResult {
                id: m.id,
                ok: status.is_success(),
                latency_ms: start.elapsed().as_millis() as u64,
                status_code: Some(status.as_u16()),
                error: if status.is_success() {
                    None
                } else {
                    Some(format!("HTTP {status}"))
                },
            },
            Err(e) => MirrorProbeResult {
                id: m.id,
                ok: false,
                latency_ms: start.elapsed().as_millis() as u64,
                status_code: None,
                error: Some(e.to_string()),
            },
        }
    });
    futures_util::future::join_all(futures).await
}

/// Extract only the two executables into a staging directory. Never honor ZIP paths.
pub fn extract_binaries<R: Read + std::io::Seek>(reader: R, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    let mut archive = zip::ZipArchive::new(reader)?;
    let mut found = [false; 2];
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        let leaf = name
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if let Some(idx) = ["ffmpeg.exe", "ffprobe.exe"]
            .iter()
            .position(|x| *x == leaf)
        {
            if found[idx] {
                bail!("压缩包中组件重复: {leaf}");
            }
            if entry.size() > 1024 * 1024 * 1024 {
                bail!("组件文件异常过大");
            }
            let mut file = fs::File::create(destination.join(&leaf))?;
            std::io::copy(&mut entry, &mut file)?;
            file.sync_all()?;
            found[idx] = true;
        }
    }
    if !found.iter().all(|x| *x) {
        bail!("ZIP 中缺少 ffmpeg.exe 或 ffprobe.exe");
    }
    Ok(())
}

pub async fn install<F: Fn(InstallProgress) + Send + Sync>(
    url: &str,
    data_dir: &Path,
    on_progress: F,
) -> Result<()> {
    let parsed = reqwest::Url::parse(url)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("下载源必须是 HTTP/HTTPS URL");
    }
    let bin = data_dir.join("bin");
    fs::create_dir_all(&bin)?;
    let staging = bin.join(format!("_install_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&staging)?;
    let zip_path = staging.join("ffmpeg.zip");
    let result = async {
        let start = Instant::now();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(900))
            .build()?;
        let response = client.get(url).send().await?.error_for_status()?;
        let total = response.content_length().unwrap_or(0);
        if total > 1024 * 1024 * 1024 {
            bail!("下载文件超出 1 GB 限制");
        }
        let mut stream = response.bytes_stream();
        let mut file = fs::File::create(&zip_path)?;
        let mut downloaded = 0;
        let mut last = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            downloaded += chunk.len() as u64;
            if downloaded > 1024 * 1024 * 1024 {
                bail!("下载文件超出 1 GB 限制");
            }
            file.write_all(&chunk)?;
            if downloaded - last >= 256 * 1024 || downloaded == total {
                last = downloaded;
                on_progress(InstallProgress {
                    stage: "downloading".into(),
                    downloaded_bytes: downloaded,
                    total_bytes: total,
                    percent: if total > 0 {
                        downloaded as f64 / total as f64 * 100.0
                    } else {
                        0.0
                    },
                    speed_bps: downloaded as f64 / start.elapsed().as_secs_f64().max(0.001),
                    message: "正在下载 FFmpeg".into(),
                });
            }
        }
        file.sync_all()?;
        drop(file);
        let progress = |stage: &str, message: &str| {
            on_progress(InstallProgress {
                stage: stage.into(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: 100.0,
                speed_bps: 0.0,
                message: message.into(),
            })
        };
        progress("extracting", "正在解压组件");
        extract_binaries(fs::File::open(&zip_path)?, &staging)?;
        progress("verifying", "正在校验版本");
        for name in ["ffmpeg.exe", "ffprobe.exe"] {
            binary_version(&staging.join(name))?;
        }
        // Promote both binaries as a pair; restore the previous installation on any failure.
        let names = ["ffmpeg.exe", "ffprobe.exe"];
        let mut backed_up = Vec::new();
        let mut installed = Vec::new();
        let promotion = (|| -> Result<()> {
            for name in names {
                let target = bin.join(name);
                let old = bin.join(format!("{name}.previous"));
                if old.exists() {
                    fs::remove_file(&old)?;
                }
                if target.exists() {
                    fs::rename(&target, &old)?;
                    backed_up.push(name);
                }
            }
            for name in names {
                fs::rename(staging.join(name), bin.join(name))?;
                installed.push(name);
            }
            Ok(())
        })();
        if let Err(e) = promotion {
            for name in installed {
                let _ = fs::remove_file(bin.join(name));
            }
            for name in backed_up {
                let _ = fs::rename(bin.join(format!("{name}.previous")), bin.join(name));
            }
            return Err(e);
        }
        for name in backed_up {
            let _ = fs::remove_file(bin.join(format!("{name}.previous")));
        }
        progress("done", "FFmpeg 与 FFprobe 已安装并生效");
        Ok(())
    }
    .await;
    if let Err(cause) = fs::remove_dir_all(&staging) {
        if cause.kind() != std::io::ErrorKind::NotFound {
            crate::runtime::log(crate::runtime::RuntimeLogEntry {
                module: "ffmpeg_installer".into(),
                stage: "install".into(),
                level: "warn".into(),
                message: format!("清理 FFmpeg 安装暂存目录失败: {cause:#}"),
                ..Default::default()
            });
        }
    }
    if let Err(ref e) = result {
        crate::runtime::log(crate::runtime::RuntimeLogEntry {
            module: "ffmpeg_installer".into(),
            stage: "install".into(),
            level: "error".into(),
            message: format!("{e:#}"),
            ..Default::default()
        });
        on_progress(InstallProgress {
            stage: "error".into(),
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 0.0,
            speed_bps: 0.0,
            message: format!("{e:#}"),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installer_extracts_only_expected_executables() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut bytes);
            for name in [
                "release/bin/ffmpeg.exe",
                "release/bin/ffprobe.exe",
                "../../evil.exe",
            ] {
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(b"fixture").unwrap();
            }
            zip.finish().unwrap();
        }
        bytes.set_position(0);
        let dir = std::env::temp_dir().join(format!("videoscan_zip_{}", uuid::Uuid::new_v4()));
        extract_binaries(bytes, &dir).unwrap();
        assert_eq!(fs::read(dir.join("ffmpeg.exe")).unwrap(), b"fixture");
        assert!(dir.join("ffprobe.exe").exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
