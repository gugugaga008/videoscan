//! Keyframe-aligned lossless exports. Source files are never overwritten.
use crate::{ffmpeg_installer::hidden_command, models::ExportedClip};
use anyhow::{bail, Context, Result};
use std::{fs, path::Path};

pub fn export_clip(
    ffmpeg: &str,
    source: &Path,
    output_dir: &Path,
    start_sec: f64,
    end_sec: f64,
    label: &str,
) -> Result<ExportedClip> {
    if !start_sec.is_finite() || !end_sec.is_finite() || start_sec < 0.0 || end_sec <= start_sec {
        bail!("剪出区间必须为有效的起止秒数");
    }
    if !source.is_file() {
        bail!("源视频不存在");
    }
    let exports = output_dir.join("exports");
    fs::create_dir_all(&exports)?;
    let id = uuid::Uuid::new_v4().to_string();
    let path = exports.join(format!(
        "clip_{:.0}_{:.0}_{}.mp4",
        start_sec,
        end_sec,
        &id[..8]
    ));
    let out = hidden_command(ffmpeg)
        .args([
            "-v",
            "error",
            "-nostdin",
            "-ss",
            &start_sec.to_string(),
            "-i",
        ])
        .arg(source)
        .args([
            "-t",
            &(end_sec - start_sec).to_string(),
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
            "-avoid_negative_ts",
            "make_zero",
            "-movflags",
            "+faststart",
            "-n",
        ])
        .arg(&path)
        .output()
        .context("无法启动 FFmpeg 剪出")?;
    if !out.status.success() {
        let _ = fs::remove_file(&path);
        bail!("无损剪出失败: {}", String::from_utf8_lossy(&out.stderr));
    }
    let record = serde_json::from_value(
        serde_json::json!({"id":id,"label":label,"startSec":start_sec,"endSec":end_sec,"path":path.to_string_lossy(),"filePath":path.to_string_lossy(),"createdAt":chrono::Utc::now().to_rfc3339()}),
    )?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_ffmpeg_lossless_clip_has_expected_duration() {
        let ffmpeg = which::which("ffmpeg").expect("验收需要真实 FFmpeg");
        let ffprobe = which::which("ffprobe").expect("验收需要真实 FFprobe");
        let dir = std::env::temp_dir().join(format!("videoscan_clip_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.mp4");
        assert!(hidden_command(&ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=10",
                "-t",
                "6",
                "-c:v",
                "libx264",
                "-g",
                "10",
                "-pix_fmt",
                "yuv420p"
            ])
            .arg(&source)
            .status()
            .unwrap()
            .success());
        let clip = export_clip(&ffmpeg.to_string_lossy(), &source, &dir, 2.0, 4.0, "片段").unwrap();
        let value = serde_json::to_value(clip).unwrap();
        let path = value
            .get("path")
            .or_else(|| value.get("filePath"))
            .unwrap()
            .as_str()
            .unwrap();
        let meta =
            crate::frame_picker::probe_video(Path::new(path), &ffprobe.to_string_lossy()).unwrap();
        assert!(
            (meta.duration - 2.0).abs() < 0.5,
            "实际时长 {}",
            meta.duration
        );
        assert!(source.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
