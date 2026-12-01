<div align="center">

# VideoScan

**Local-first video understanding for your desktop**

Turn long videos into a searchable, clip-ready knowledge base —
frames are extracted on-device, vision models are yours to choose.

[![Version](https://img.shields.io/badge/version-1.2.0-blue)]()
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-lightgrey)]()
[![License: MIT](https://img.shields.io/badge/license-MIT-green)]()

[English](README.md) · [简体中文](README.zh-CN.md)

</div>

---

![VideoScan workbench](assets/hero-workbench.png)

## Why VideoScan

You have hours of footage and no time to watch it. VideoScan watches it for you:

1. **Extract** — an on-device adaptive frame sampler picks the most informative frames (local, no upload).
2. **Understand** — a vision model of *your choice* produces descriptions, tags, highlights and time-coded segments.
3. **Consume** — search everything, jump to any moment with a click, export clips and Markdown reports.

Your videos never leave your machine. Only the frames you choose to analyze are sent to the model provider you configure — including fully local ones.

## Highlights

- 🎞 **Adaptive local frame sampling** — scene-diff bucketing, stability waiting, quality checks, dedup; 5×5 contact sheets.
- 🔍 **Everything searchable** — descriptions, tags, OCR text from frames, across projects.
- 🖥 **Five-mode studio** — timeline playback with multi-track highlights, editable reports, frame gallery, process inspector (actual prompts, raw JSON, word-level diff), and multi-turn video Q&A with clickable time references.
- 🔌 **Bring your own model** — any OpenAI-compatible provider: OpenAI, OpenRouter, Bailian, SiliconFlow, Ollama (fully local), or a custom endpoint. Per-stage routing: overview / detail / fusion / Q&A can each use a different model.
- ⏰ **Scheduled analysis with guard rails** — night windows, per-run video/token/cost budgets, circuit breaker, run history.
- 🚀 **Instant playback** — three-tier engine (native → probed native → live transcode) opens any codec within ~1.5s, hardware encoders auto-detected.
- 🛡 **Resilient by design** — automatic image downscaling on oversized payloads, 429 pacing per provider, timestamp self-healing, streaming thinking + answers.
- 💾 **Local-first data** — SQLite (WAL), portable data root, safe migration, ZIP backups, redacted diagnostics.

## Screenshots

All screenshots are real runs on open-license footage (Mixkit) with actual model calls — no mockups, no staged data.

### The five-mode studio

**① Timeline playback** — the real video with heat/highlight/detail tracks. Story cards highlight and scroll with playback; click any card or track to jump; export clips losslessly.

![Timeline playback](assets/hero-workbench.png)

**② Overview report** — the vision model's time-coded report: overall summary, per-segment descriptions, tags. Fully editable, exportable as Markdown; OCR text in the report jumps straight to that moment.

![Overview report](assets/overview-report.png)

**③ Process inspector** — nothing hidden: each pipeline step's real duration and token cost, the actual System/User prompts sent, raw JSON responses, and a word-level diff where green marks what detail-look added to the first draft.

![Process inspector](assets/process-inspector.png)

**④ Frame gallery** — every extracted frame with its sharpness score and bucket tag (hot / detail / rejected). Zoom, jump to the timestamp, save the original, or set any frame as the cover.

![Frame gallery](assets/frame-gallery.png)

**⑤ Video Q&A** — multi-turn chat grounded in the saved analysis. Answers carry clickable `[MM:SS]` timecodes that jump the player; ranges not covered by keyframes are called out honestly instead of invented.

![Video Q&A](assets/ask-video.png)

### Library & execution

**Media library** — projects, disk folder tree, favorites, tag and duration filters. Cards show the AI description and tags; re-importing is deduplicated by head/tail fingerprint and existing results are kept.

![Media library](assets/library.png)

**Task queue** — local frame extraction and model requests run on two concurrent channels with live progress; queued tasks can be reordered, paused, resumed, and failed tasks resume without re-billing completed stages.

![Task queue](assets/task-queue.png)

### Themes & languages

Dark, light and system themes with instant Chinese ↔ English switching across every screen.

![Light theme, English UI](assets/library-light-en.png)

## Install

Download the latest installer from [**Releases**](https://github.com/gugugaga008/videoscan/releases):

| File | Purpose |
|---|---|
| `VideoScan_x.y.z_x64-setup.exe` | NSIS installer (recommended) |
| `VideoScan_x.y.z_x64_en-US.msi` | MSI installer |

Requirements: Windows 10/11 x64, WebView2 (pre-installed on most systems). FFmpeg/FFprobe are detected automatically and can be installed in-app with one click.

> Builds are unsigned; Windows SmartScreen may show an "unknown publisher" prompt the first time.

## Getting started

Three steps on first launch:

1. **Tools** — FFmpeg/FFprobe detected; install to a private directory or point to existing binaries.
2. **Provider** — add an OpenAI-compatible endpoint, test the connection, assign models per stage.
3. **Data** — pick a data directory, then import videos or folders. Source files are never moved or modified; duplicates are detected by fingerprint.

## Privacy & data

- All analysis data lives in the directory you choose (SQLite + artifacts). Nothing is telemetry'd.
- API keys are stored locally in the app database; **backups may contain keys** — treat them as secrets.
- With cloud providers, frames and prompts are sent to *that* provider only. With Ollama, everything stays on your machine.
- The diagnostics ZIP is redacted before writing to disk or export.

## Build from source

Requires Node.js 20+, pnpm, Rust MSVC toolchain, and WebView2.

```powershell
pnpm install
pnpm tauri dev        # run in dev mode

pnpm build            # type-check + frontend build
cargo test --manifest-path src-tauri/Cargo.toml
node src/verify-v11-ui.mjs
node src/components/studio/verify-studio.mjs
pnpm tauri build      # installer bundles
```

Rust integration tests exercise a real FFmpeg/FFprobe — make sure both are on `PATH`. Use `VIDEOSCAN_APP_DATA_DIR` to isolate a dev data root.

## Known limitations

- Budget guard rails are based on provider-reported usage; in-flight requests finish gracefully, so cost can slightly exceed the cap.
- Scheduled analysis requires the app to be running (tray mode recommended); it does not wake the machine.
- Lossless clip export (`-c copy`) snaps to source keyframes; start points may shift slightly.

## Documentation

- [Product spec (PRD)](docs/01-PRODUCT-PRD.md)
- [Data & storage spec](docs/02-DATA-AND-STORAGE-SPEC.md)
- [Rust backend & IPC spec](docs/03-RUST-BACKEND-AND-IPC-SPEC.md)
- [Frontend UI spec](docs/04-FRONTEND-UI-AND-ANIMATION-SPEC.md)
- [v1.1 stability & features](docs/07-V1.1-AUDIT-AND-STABILITY-FIX-SPEC.md) · [v1.2 playback & resilience](docs/11-V1.2-INSTANT-PLAYBACK-AND-RESILIENCE-SPEC.md)
- [UI prototype (source of truth)](docs/prototype/videoscan-v1-prototype.html)

## License

Released under the [MIT License](LICENSE).
