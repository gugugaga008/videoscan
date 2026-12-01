<div align="center">

# VideoScan

**本地优先的桌面视频视觉理解工作台**

把长视频变成可检索、可剪取的知识库 ——
抽帧在本机完成，视觉模型由你选择。

[![Version](https://img.shields.io/badge/version-1.2.0-blue)]()
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-lightgrey)]()
[![License: MIT](https://img.shields.io/badge/license-MIT-green)]()

[English](README.md) · [简体中文](README.zh-CN.md)

</div>

---

![VideoScan 工作台](assets/hero-workbench.png)

<p align="center">
  <img src="assets/library.png" width="49%" alt="媒体库：分析完成的视频卡片">
  <img src="assets/frame-gallery.png" width="49%" alt="帧画廊：带清晰度评分的真实抽帧">
</p>

## 为什么需要 VideoScan

你有很多小时的素材，却没有时间一帧帧看。VideoScan 替你看：

1. **抽取** —— 本机自适应抽帧引擎挑出最有信息量的画面（本地完成，不上传原片）。
2. **理解** —— 由*你选择*的视觉模型生成描述、标签、精彩片段与带时间码的分段。
3. **消费** —— 全文检索、一键跳转到任意时刻、导出片段与 Markdown 报告。

视频始终留在你的电脑上。只有你选择分析的帧会发送给你配置的模型供应商 —— 包括完全本地的 Ollama。

## 特性亮点

- 🎞 **本地自适应抽帧** —— 帧差分桶、稳定等待、质量检查、去重，5×5 总览拼图。
- 🔍 **一切皆可搜** —— 描述、标签、画面 OCR 文字，跨项目全局检索。
- 🖥 **五模式工作台** —— 多轨时间轴跳播、可编辑成果、帧画廊、过程透视（真实 Prompt / 原始 JSON / 词级 Diff）、带可点击时间引用的多轮视频追问。
- 🔌 **自带模型接入** —— 任意 OpenAI 兼容供应商：OpenAI、OpenRouter、百炼、SiliconFlow、Ollama（全本地）或自定义端点；总览 / 细节 / 融合 / 追问四阶段可分别路由不同模型。
- ⏰ **定时分析 + 护栏** —— 夜间时间窗、按次运行的视频 / Token / 费用预算、熔断与运行历史。
- 🚀 **极速播放** —— 三级引擎（原生 → 探测原生 → 实时转码），任意编码约 1.5 秒内起播，自动探测硬件编码器。
- 🛡 **全程韧性** —— 超大图片自动降级、按供应商防 429 节拍、时间戳自愈、流式思考与流式回答。
- 💾 **本地优先数据** —— SQLite（WAL）、可搬移数据根目录、安全迁移、ZIP 备份、脱敏诊断。

## 安装

从 [**Releases**](https://github.com/gugugaga008/videoscan/releases) 下载最新安装包：

| 文件 | 用途 |
|---|---|
| `VideoScan_x.y.z_x64-setup.exe` | NSIS 安装包（推荐） |
| `VideoScan_x.y.z_x64_en-US.msi` | MSI 安装包 |

要求：Windows 10/11 x64、WebView2（多数系统已内置）。FFmpeg/FFprobe 自动检测，缺失时可在应用内一键安装。

> 构建产物未签名，首次运行 Windows SmartScreen 可能提示“未知发布者”。

## 快速上手

首次启动三步引导：

1. **工具** —— 检测 FFmpeg/FFprobe；一键安装到私有目录，或指定已有程序路径。
2. **供应商** —— 添加 OpenAI 兼容端点并测试连接，为各阶段分配模型。
3. **数据** —— 选择数据目录，导入视频或文件夹。源文件不会被移动或修改；指纹防重，重复导入自动跳过。

## 隐私与数据

- 所有分析数据保存在你指定的目录（SQLite + 产物文件），无任何遥测上报。
- API Key 保存在本地应用数据库中；**备份可能包含密钥**，请按敏感文件对待。
- 使用云供应商时，帧与提示词只发送给该供应商；使用 Ollama 则完全在本机处理。
- 诊断 ZIP 在写盘与导出前均经过双重脱敏。

## 从源码构建

需要 Node.js 20+、pnpm、Rust MSVC 工具链与 WebView2。

```powershell
pnpm install
pnpm tauri dev        # 开发模式运行

pnpm build            # 类型检查 + 前端构建
cargo test --manifest-path src-tauri/Cargo.toml
node src/verify-v11-ui.mjs
node src/components/studio/verify-studio.mjs
pnpm tauri build      # 打包安装程序
```

Rust 集成测试会调用真实 FFmpeg/FFprobe，请确保二者在 `PATH` 中。开发时可用 `VIDEOSCAN_APP_DATA_DIR` 隔离数据根目录。

## 已知限制

- 费用护栏基于供应商返回的用量统计；在途请求会温和完成，开销可能小幅超出上限。
- 定时分析需要应用保持运行（建议启用托盘）；不会唤醒电脑。
- 无损剪出（`-c copy`）受源文件关键帧约束，起点可能略有偏移。

## 文档

- [产品规格（PRD）](docs/01-PRODUCT-PRD.md)
- [数据与存储规格](docs/02-DATA-AND-STORAGE-SPEC.md)
- [Rust 后端与 IPC 规格](docs/03-RUST-BACKEND-AND-IPC-SPEC.md)
- [前端 UI 规格](docs/04-FRONTEND-UI-AND-ANIMATION-SPEC.md)
- [v1.1 稳定性修复](docs/07-V1.1-AUDIT-AND-STABILITY-FIX-SPEC.md) · [v1.2 极速播放与容错](docs/11-V1.2-INSTANT-PLAYBACK-AND-RESILIENCE-SPEC.md)
- [UI 定稿原型（交互真源）](docs/prototype/videoscan-v1-prototype.html)

## 许可

基于 [MIT License](LICENSE) 发布。
