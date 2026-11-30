# 03 · Rust 后端架构与 Tauri IPC 接口契约

---

## 1. Rust 模块目录结构（`src-tauri/src/`）

```text
src-tauri/src/
├── main.rs                 # Windows subsystem 入口
├── lib.rs                  # Tauri Builder、状态注册、全部 #[tauri::command] 路由
├── models.rs               # 全部强类型数据模型与默认预设
├── store.rs                # SQLite 持久化、旧库自动迁移、标签聚合、全局检索、目录迁移与空间统计
├── bitmap_font.rs          # 零依赖高清点阵字体（大图时间戳角标）
├── frame_picker.rs         # 原生自适应抽帧器 + 淘汰帧收集 + 封面生成 + 取消检查 + 二阶段片段抽帧
├── vision_client.rs        # 多供应商 OpenAI 兼容客户端、429/5xx 指数退避重试、localhost 绕过代理、拉取模型清单
├── pipeline.rs             # 单视频 4 阶段执行引擎（含阶段级断点续传与 Rendered Prompt 落盘）
├── queue_manager.rs        # 双通道并发任务调度器（抽帧 Semaphore + VLM Semaphore + 上移/下移 + CancellationToken）
├── ffmpeg_installer.rs     # FFmpeg/FFprobe 自动探测、国内镜像测速、流式下载进度、ZIP 解压与校验
├── clip_exporter.rs        # FFmpeg 无损切片导出 (-c copy)
└── ask_video.rs            # 视频多轮追问（组装视频上下文 + 解析 [MM:SS] 引用）
```

### 建议在 `src-tauri/Cargo.toml` 增量引入的 crate
- `sha2 = "0.10"`（计算文件头尾 64KB 指纹 `edge_hash`）
- `zip = "2"`（解压下载的 FFmpeg Windows `.zip` 并导出备份包）
- `tokio-util = "0.7"`（提供 `CancellationToken` 用于精准取消运行中的队列任务）
- `futures-util = "0.3"`（流式下载 FFmpeg 计算实时字节进度）
- （可选）`tauri-plugin-window-state` 或直接使用 Tauri 内置 `Window` API 控制最小化/最大化/关闭

---

## 2. 双通道并发调度器设计（`queue_manager.rs`）

### 2.1 核心架构
- 维护两把可动态调整的并发锁（`Arc<tokio::sync::Semaphore>` 或按当前 `ConcurrencySettings` 控制的并发计数器）：
  - `extract_permits`：控制同时执行本地 FFmpeg 抽帧与大图合成的任务数（默认 `2`，范围 `1..=6`）。
  - `vlm_permits`：控制同时发起视觉大模型 HTTP 请求的并发数（默认 `3`，范围 `1..=10`）。
- 维护 `active_tokens: Mutex<HashMap<String, CancellationToken>>`：
  - 每个正在运行的任务持有独立的 `CancellationToken`。
  - 当用户点击 **「取消」** 或 **「暂停」** 时，立即 `token.cancel()`，并在 `frame_picker` 采样循环、候选帧抽取与 `vision_client` HTTP 请求中通过 `tokio::select!` / 轮询标记立即中止子进程（`child.kill()`）和网络请求。

### 2.2 任务队列排序（上移 / 下移 / 置顶）
- 队列任务按 `task_queue.position ASC` 调度。
- 调度循环每次取 `status == 'queued'` 且 `position` 最小的任务分配槽位。
- `reorder_queue_task(task_id, direction: "up" | "down" | "top")`：
  - `up`：在列表中找到相邻的前一条任务，原子交换两者的 `position` 并写回 SQLite。
  - `down`：与相邻的后一条任务交换 `position`。
  - `top`：将其 `position` 设为 `min_position - 1`。
  - 每次变更立刻广播 `queue-updated` 事件刷新前端列表。

### 2.3 阶段级断点续传与启动安全恢复
- 软件启动初始化 `QueueManager` 时，自动扫描 `task_queue` 中残留的 `status = 'running'` 记录（上次异常退出遗留），重置为 `paused` 或 `queued`，避免界面永久卡死在“运行中”。
- **断点续传逻辑**（`retry_queue_task`）：
  - 若 `video.extraction.is_some()` 且有效 → 跳过 Stage 1 抽帧，直接从 Stage 2 总览开始；
  - 若 `video.overview.is_some()` 且有效 → 跳过 Stage 1 & 2，直接从 Stage 3/4 二次细节精看开始；
  - 保证不重复浪费已花掉的大模型 Token。

---

## 3. FFmpeg 国内源测速与一键安装器（`ffmpeg_installer.rs`）

### 3.1 自动发现优先级
1. 用户在设置中手动填写的 `ffmpeg_path` / `ffprobe_path`（若存在且可执行）
2. 应用私有安装目录 `<dataDir>/bin/ffmpeg.exe` 与 `<dataDir>/bin/ffprobe.exe`
3. 系统 `PATH`（`which::which("ffmpeg")`）

### 3.2 内置默认下载源（经本机实测验证）
```rust
pub struct FfmpegMirror {
    pub id: String,
    pub name: String,
    pub url: String,
    pub region: String, // "cn" | "global" | "custom"
    pub description: String,
}
```
默认预置 4 条源：
1. `gh-proxy-btbn`（默认首选）：`https://gh-proxy.com/https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip`（实测 1.1s HTTP 206）
2. `gyan-official`：`https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip`（官方轻量精简版，实测 2.5s HTTP 206）
3. `ghproxy-net-btbn`：`https://ghproxy.net/https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip`（国内备用源）
4. `github-btbn-direct`：`https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip`（GitHub 官方直连）

### 3.3 测速与安装流程
- **测速 (`probe_ffmpeg_mirrors`)**：并发向所有内置源发送带 `Range: bytes=0-1024` 头的 GET 请求（超时 8 秒），返回每条源的 `{ id, ok, latencyMs, statusCode, error }`。
- **一键安装 (`install_ffmpeg_from_mirror`)**：
  1. 流式下载 `.zip` 到 `<dataDir>/bin/_tmp_ffmpeg.zip`，每下载 256KB 推送一次 `ffmpeg-install-progress` 事件（含 `stage: "downloading" | "extracting" | "verifying" | "done" | "error"`, `downloadedBytes`, `totalBytes`, `percent`, `speedBps`）。
  2. 用 `zip::ZipArchive` 遍历压缩包，定位末尾为 `/ffmpeg.exe` 与 `/ffprobe.exe` 的条目并直接流式解压到 `<dataDir>/bin/`。
  3. 删除临时 zip，执行 `ffmpeg -version` 与 `ffprobe -version` 校验退出码为 0 并解析版本号。

---

## 4. 全量 Tauri Commands 契约（`lib.rs`）

所有 Command 统一返回 `Result<T, String>`，错误信息使用清晰可读的中文或结构化文案。

### 4.1 环境、设置与存储管理
| Command | 参数 | 返回值 | 说明 |
|---|---|---|---|
| `get_tool_status` | 无 | `ToolStatus` | 检测 FFmpeg/FFprobe 版本、来源、数据目录 |
| `get_settings` | 无 | `AppSettings` | 读取全部 7 分区设置 |
| `save_settings` | `settings: AppSettings` | `AppSettings` | 保存设置并动态刷新并发调度器上限 |
| `probe_ffmpeg_mirrors` | `custom_url: Option<String>` | `Vec<MirrorProbeResult>` | 并发测速内置源与自定义源 |
| `install_ffmpeg_from_mirror` | `url: String` | `ToolStatus` | 流式下载并安装到 `<dataDir>/bin/` |
| `get_storage_stats` | 无 | `StorageStats` | 统计原帧/细节帧/大图/导出/数据库占用字节数 |
| `change_data_dir` | `new_dir: String, migrate: bool` | `ToolStatus` | 切换主数据存储目录并按需安全迁移旧数据 |
| `cleanup_intermediate_frames` | `project_id: Option<String>` | `CleanupResult` | 清理中间原始帧，返回释放的 MB 数 |
| `export_data_backup` | `dest_zip_path: String` | `String` | 导出数据库、设置与报告备份 zip |

### 4.2 供应商管理与阶段模型路由（解耦）
| Command | 参数 | 返回值 | 说明 |
|---|---|---|---|
| `list_providers` | 无 | `Vec<ProviderConfig>` | 获取全部已配置供应商 |
| `upsert_provider` | `provider: ProviderConfig` | `ProviderConfig` | 新增或更新供应商配置 |
| `delete_provider` | `provider_id: String` | `()` | 删除供应商（若被某阶段引用则提示/自动回退） |
| `test_provider_connection` | `provider: ProviderConfig, model: Option<String>` | `ConnectionTestResult` | 测连通并返回延迟 ms 与回复摘要 |
| `fetch_provider_models` | `provider: ProviderConfig` | `Vec<String>` | 调用 `GET <base_url>/models` 自动拉取模型列表 |

### 4.3 项目、媒体库、导入与搜索
| Command | 参数 | 返回值 | 说明 |
|---|---|---|---|
| `list_projects` | 无 | `Vec<ProjectSummary>` | 返回项目列表及各自视频数、总时长、费用汇总 |
| `upsert_project` | `project: ProjectInput` | `ProjectRecord` | 新建或编辑项目（名称/颜色/绑定提示词预设） |
| `delete_project` | `project_id: String, move_videos_to: Option<String>` | `()` | 删除项目（视频默认移入未分类，不误删原文件） |
| `import_videos` | `paths: Vec<String>, project_id: String, recursive: bool` | `ImportResult` | 导入文件/目录，头尾指纹防重复，返回 `{ imported, skippedDuplicates, relocated }` |
| `sync_project_folders` | `project_id: String` | `ImportResult` | 扫描项目关联本地目录发现新增视频 |
| `list_videos` | `filter: VideoListFilter` | `Vec<VideoRecord>` | 按项目、本地文件夹、星标、状态、搜索词筛选 |
| `get_video` | `video_id: String` | `Option<VideoRecord>` | 读取单个视频完整档案 |
| `move_videos_to_project` | `video_ids: Vec<String>, project_id: String` | `()` | 批量归类视频到指定项目 |
| `toggle_video_star` | `video_id: String, starred: bool` | `VideoRecord` | 收藏/取消收藏 |
| `set_video_cover` | `video_id: String, frame_path: String` | `VideoRecord` | 从帧画廊设指定帧为视频封面 |
| `update_video_summary` | `video_id: String, title: String, enriched_summary: String` | `VideoRecord` | 支持用户手动修订标题与描述 |
| `delete_video` | `video_id: String, delete_artifacts: bool` | `()` | 移除记录（可选同时删除缓存产物） |
| `global_search` | `query: String, scope: String` | `GlobalSearchResult` | 跨视频、OCR 画面文字、时间轴片段全维度检索 |

### 4.4 标签中心
| Command | 参数 | 返回值 | 说明 |
|---|---|---|---|
| `list_tags_summary` | `project_id: Option<String>, folder: Option<String>` | `Vec<TagStat>` | 获取指定范围内的标签云与频次 |
| `filter_videos_by_tags` | `tags: Vec<String>, match_mode: String, project_id: Option<String>, folder: Option<String>` | `Vec<VideoRecord>` | 支持 `AND` / `OR` 组合筛选 |
| `update_video_tags` | `video_id: String, tags: Vec<String>` | `VideoRecord` | 手动增删单个视频的标签 |
| `merge_tags` | `source_tags: Vec<String>, target_tag: String` | `usize` | 合并多个同义标签，返回受影响视频数 |
| `rename_tag` / `delete_tag` | `old_tag / target` | `usize` | 全局重命名或删除某标签 |

### 4.5 任务队列与执行控制
| Command | 参数 | 返回值 | 说明 |
|---|---|---|---|
| `enqueue_tasks` | `video_ids: Vec<String>, task_kind: String` | `Vec<QueueTask>` | 加入并发队列（`full` / `extract` / `overview` / `detail`） |
| `list_queue_tasks` | 无 | `QueueSnapshot` | 返回全部队列项 + 实时并发槽位占用统计 |
| `reorder_queue_task` | `task_id: String, direction: String` | `Vec<QueueTask>` | `up` / `down` / `top` 实时调序 |
| `pause_queue_task` / `resume_queue_task` | `task_id: String` | `QueueTask` | 暂停/恢复单任务 |
| `cancel_queue_task` | `task_id: String` | `QueueTask` | 立即取消并终止底层进程/网络请求 |
| `retry_queue_task` | `task_id: String` | `QueueTask` | 失败任务断点续跑 |
| `clear_completed_tasks` | 无 | `usize` | 清理已完成/已取消的历史队列记录 |

### 4.6 单视频高级动作（片段编辑、无损剪出、追问、导出）
| Command | 参数 | 返回值 | 说明 |
|---|---|---|---|
| `update_detail_segments` | `video_id: String, segments: Vec<DetailSegment>` | `VideoRecord` | 审核/增删/微调待细看片段 |
| `export_video_clip` | `video_id: String, start_sec: f64, end_sec: f64, label: String` | `ExportedClip` | FFmpeg `-ss -to -c copy` 无损剪出片段 |
| `ask_video` | `video_id: String, question: String` | `ChatMessage` | 基于视频记忆回答问题并解析 `[MM:SS]` 引用 |
| `list_video_chats` / `clear_video_chats` | `video_id: String` | `Vec<ChatMessage>` / `()` | 读取/清空视频追问历史 |
| `get_prompt_presets` / `save_custom_preset` / `delete_custom_preset` | 预设对象 | `Vec<PromptPreset>` | 提示词模板增删改查 |
| `get_markdown_report` / `export_markdown_report` | `video_id, dest_path` | `String` | 生成并导出 Markdown 档案 |

---

## 5. Tauri 实时推送事件（Events）

| 事件名 | Payload | 触发时机与前端用途 |
|---|---|---|
| `pipeline-progress` | `{ taskId, videoId, stage, progress, message, level, previewFramePath?, activeSegment?, streamChunk?, timestamp }` | 驱动任务队列的 **4 阶段亮点动效**（如刚抽出帧时推送 `previewFramePath` 弹出胶片缩略图；细节精看时推送 `activeSegment` 激活聚焦脉冲框） |
| `queue-updated` | `QueueSnapshot` | 任何任务入队、调序、槽位占用变化、状态流转时广播，保持顶栏徽标与队列页实时同步 |
| `ffmpeg-install-progress` | `{ stage, downloadedBytes, totalBytes, percent, speedBps, message }` | 驱动设置页与引导页的 FFmpeg 一键安装实时进度条 |
