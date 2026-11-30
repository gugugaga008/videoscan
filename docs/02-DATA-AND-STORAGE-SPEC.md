# 02 · 数据模型、SQLite 表结构与存储目录规范

> 本规范是 Rust 后端（`src-tauri/src/models.rs` / `store.rs`）与 TypeScript 前端（`src/types.ts`）之间的**强类型数据契约**。所有 JSON 序列化均强制使用 `#[serde(rename_all = "camelCase")]`。

---

## 1. 数据存储目录体系（支持用户自定义位置）

### 1.1 引导指针文件（固定在系统 AppData 目录）
由于用户可以把主数据目录改到 `D:\VideoScan_Data` 或移动硬盘，系统必须有一个轻量的**引导配置文件**始终留在 `app.path().app_data_dir()` 下：

```text
%APPDATA%\com.videoscan.desktop\
└── bootstrap.json          # {"dataDir": "D:\\VideoScan_Data", "storageLayout": "by_project"}
```

- 启动时先读 `bootstrap.json` 取得 `dataDir`（若文件不存在或目录不可访问，回退到 `%APPDATA%\com.videoscan.desktop\data`）。
- 所有业务数据、数据库、缓存帧、大图、报告、私有 FFmpeg 均存放在 `dataDir` 下：

```text
<dataDir>/
├── videoscan.db                        # SQLite 主数据库 (WAL 模式)
├── bin/                                # 一键安装的私有 FFmpeg/FFprobe 目录
│   ├── ffmpeg.exe
│   └── ffprobe.exe
├── projects/                           # storageLayout == "by_project"（默认）
│   └── <project_slug>_<short_id>/
│       └── <video_stem>_<short_id>/
│           ├── cover.jpg               # 视频封面（默认取首个清晰帧，支持帧画廊手动替换）
│           ├── contact_sheet.jpg       # 一阶段总览大图（可有多张 _02.jpg）
│           ├── frames/                 # 一阶段全分辨率关键帧（清理中间帧时可删）
│           ├── rejected_frames/        # 被质检淘汰的样本缩略图（最多保留 12 张供过程透视查看）
│           ├── detail_segments/        # 二阶段局部密抽产物
│           │   └── seg_01/
│           │       ├── detail_sheet.jpg
│           │       └── *.jpg
│           ├── exports/                # 无损剪出的精彩短视频片段 (clip_*.mp4)
│           ├── selected.json           # 兼容 frame_picker 的抽帧清单
│           ├── report.md               # 自动生成的 Markdown 档案
│           └── report.json             # 完整结构化报告快照
└── backups/                            # 手动导出的数据备份包
```

### 1.2 切换数据存储目录的安全迁移规则
调用 `change_data_dir(new_dir, migrate_existing: bool)` 时必须严格遵循原子安全步骤：
1. 校验 `new_dir` 可创建且具备读写权限，且不是当前 `dataDir` 的子目录（防止递归复制死循环）。
2. 若 `migrate_existing == true`：
   - 对当前 SQLite 连接执行 `PRAGMA wal_checkpoint(TRUNCATE);` 并暂时关闭连接。
   - 递归复制 `videoscan.db`、`projects/`、`bin/` 到 `new_dir`（跨盘符必须 copy + verify，不可直接 `fs::rename`）。
   - 打开新目录的 `videoscan.db`，批量更新 `videos.output_dir` 与产物路径前缀为新 `dataDir` 路径。
   - 原子写入 `bootstrap.json` 指向 `new_dir`。
   - 迁移完成后保留旧目录（或在 UI 提示用户确认后再手动删除），确保零数据丢失风险。
3. 若 `migrate_existing == false`：直接写入 `bootstrap.json` 并初始化新目录的空库/沿用设置。

### 1.3 中间帧清理边界
调用 `cleanup_intermediate_frames(project_id?: Option<String>)` 时：
- **允许删除**：`frames/*.jpg`、`rejected_frames/*.jpg`、`detail_segments/seg_*/0*.jpg`（非 `detail_sheet*.jpg`）。
- **严禁删除**：`cover.jpg`、`contact_sheet*.jpg`、`detail_sheet*.jpg`、`exports/*.mp4`、`report.md`、`report.json`、`selected.json`、`videoscan.db`。

---

## 2. SQLite 数据库 Schema（DDL）

在 `store.rs` 初始化时执行建表，并对现有旧版 `videoscan.db`（仅有 `settings` 和 `videos` 两张表）执行幂等 `ALTER TABLE` 升级迁移（检查 `PRAGMA table_info(...)` 后按需补列）。

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

-- 1. 应用全局设置（JSON 键值表，含外观、语言、并发、抽帧参数、路由、自定义提示词等）
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- 2. 项目 / 虚拟合集表
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    color TEXT NOT NULL DEFAULT '#38bdf8',
    default_preset_id TEXT NOT NULL DEFAULT 'general',
    linked_folders_json TEXT NOT NULL DEFAULT '[]', -- 关联的本地磁盘目录列表，用于「同步」
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 3. 供应商配置表（与阶段模型路由完全解耦）
CREATE TABLE IF NOT EXISTS providers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    base_url TEXT NOT NULL,
    api_key TEXT NOT NULL DEFAULT '',
    models_json TEXT NOT NULL DEFAULT '[]',         -- Vec<String>
    price_per_million_rmb REAL NOT NULL DEFAULT 0.0,
    timeout_sec INTEGER NOT NULL DEFAULT 180,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_latency_ms INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 4. 视频资产主表（向后兼容现有字段并扩展项目、目录、指纹、收藏、封面）
CREATE TABLE IF NOT EXISTS videos (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL DEFAULT 'default',
    source_folder TEXT NOT NULL DEFAULT '',         -- 所在磁盘父目录，用于目录树分组
    edge_hash TEXT NOT NULL DEFAULT '',             -- 头尾 64KB + size SHA256，防重复导入
    file_path TEXT UNIQUE NOT NULL,
    filename TEXT NOT NULL,
    cover_path TEXT NOT NULL DEFAULT '',            -- 封面图路径
    starred INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'idle',
    record_json TEXT NOT NULL,                      -- 完整 VideoRecord 序列化 JSON
    search_text TEXT NOT NULL,                      -- 全文检索聚合文本（含标题/描述/标签/OCR/时间轴）
    ocr_text TEXT NOT NULL DEFAULT '',              -- 单独聚合 OCR 文字便于定向检索
    total_tokens INTEGER NOT NULL DEFAULT 0,
    estimated_cost_rmb REAL NOT NULL DEFAULT 0.0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_videos_project ON videos(project_id);
CREATE INDEX IF NOT EXISTS idx_videos_folder ON videos(source_folder);
CREATE INDEX IF NOT EXISTS idx_videos_edge_hash ON videos(edge_hash);
CREATE INDEX IF NOT EXISTS idx_videos_updated ON videos(updated_at DESC);

-- 5. 规范化标签关联表（支撑标签中心快速统计、AND/OR 组合筛选与同义标签合并）
CREATE TABLE IF NOT EXISTS video_tags (
    video_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT 'ai',              -- 'ai' | 'manual'
    PRIMARY KEY (video_id, tag),
    FOREIGN KEY (video_id) REFERENCES videos(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_video_tags_tag ON video_tags(tag);

-- 6. 持久化任务队列（支持上移/下移调序、软件重启恢复、断点续跑）
CREATE TABLE IF NOT EXISTS task_queue (
    id TEXT PRIMARY KEY,
    video_id TEXT NOT NULL,
    project_id TEXT NOT NULL DEFAULT 'default',
    task_kind TEXT NOT NULL DEFAULT 'full',         -- 'full' | 'extract' | 'overview' | 'detail'
    status TEXT NOT NULL DEFAULT 'queued',          -- 'queued' | 'running' | 'paused' | 'completed' | 'failed' | 'cancelled'
    current_stage TEXT NOT NULL DEFAULT 'idle',     -- 'extract' | 'overview' | 'detail' | 'enrich'
    progress REAL NOT NULL DEFAULT 0.0,
    position INTEGER NOT NULL DEFAULT 0,            -- 队列排序权重（上移/下移直接交换 position）
    retry_count INTEGER NOT NULL DEFAULT 0,
    error_message TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (video_id) REFERENCES videos(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_queue_pos ON task_queue(position ASC);

-- 7. 视频追问对话记录（Ask Video 模式持久化）
CREATE TABLE IF NOT EXISTS video_chats (
    id TEXT PRIMARY KEY,
    video_id TEXT NOT NULL,
    role TEXT NOT NULL,                             -- 'user' | 'assistant'
    content TEXT NOT NULL,
    citations_json TEXT NOT NULL DEFAULT '[]',      -- Vec<{ sec: f64, label: String }>
    created_at TEXT NOT NULL,
    FOREIGN KEY (video_id) REFERENCES videos(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_chats_video ON video_chats(video_id, created_at ASC);
```

---

## 3. 核心数据结构变更（Rust ↔ TypeScript 契约）

### 3.1 供应商与阶段模型路由（核心解耦）

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub models: Vec<String>,
    pub price_per_million_rmb: f64,
    pub timeout_sec: u64,
    pub enabled: bool,
    pub last_latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageModelRoute {
    pub provider_id: String,
    pub model: String,
    /// "high" | "auto" | "low"（merge 阶段可为 "text"）
    pub image_detail: String,
    pub temperature: f32,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoutingConfig {
    pub overview: StageModelRoute,
    pub detail: StageModelRoute,
    pub merge: StageModelRoute,
    pub ask: StageModelRoute,
    pub use_llm_merge: bool,
}
```

### 3.2 新增的外观、并发、FFmpeg 源与存储设置

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceSettings {
    /// "zh-CN" | "en-US"
    pub language: String,
    /// "dark" | "light" | "system"
    pub theme: String,
    /// "comfortable" | "compact"
    pub density: String,
    /// "tray" | "exit"
    pub close_behavior: String,
    pub reduce_motion: bool,
    pub onboarding_completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConcurrencySettings {
    /// 1..=6 (default 2)
    pub max_extract_workers: usize,
    /// 1..=10 (default 3)
    pub max_vlm_workers: usize,
    /// 0..=5 (default 3)
    pub max_retries: u32,
    pub retry_base_delay_ms: u64,
    pub auto_run_detail_pass: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSettings {
    pub data_dir: String,
    /// "by_project" | "flat"
    pub storage_layout: String,
}
```

### 3.3 过程透视与淘汰帧增量字段

在 `ExtractionResult`、`OverviewResult`、`SegmentDetailResult`、`EnrichedResult` 上增量补充以下字段（向后兼容旧记录用 `#[serde(default)]`）：

- `ExtractionResult`:
  - `#[serde(default)] pub rejected_frames: Vec<FrameItem>`（最多保存前 12 张最具代表性的淘汰帧缩略图，供「帧画廊」和「过程透视」查看）
  - `#[serde(default)] pub cover_path: String`
- `OverviewResult`:
  - `#[serde(default)] pub rendered_prompt: String`（实际发给模型的完整 User Prompt，供「过程透视」展示）
  - `#[serde(default)] pub estimated_cost_rmb: f64`
- `SegmentDetailResult`:
  - `#[serde(default)] pub rendered_prompt: String`
  - `#[serde(default)] pub estimated_cost_rmb: f64`
- `VideoRecord`:
  - `#[serde(default = "default_project_id")] pub project_id: String`
  - `#[serde(default)] pub source_folder: String`
  - `#[serde(default)] pub edge_hash: String`
  - `#[serde(default)] pub cover_path: String`
  - `#[serde(default)] pub starred: bool`
  - `#[serde(default)] pub manual_tags: Vec<String>`
  - `#[serde(default)] pub exported_clips: Vec<ExportedClip>`

### 3.4 全局搜索返回结构

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSearchResult {
    pub videos: Vec<VideoRecord>,
    pub ocr_hits: Vec<OcrSearchHit>,
    pub moment_hits: Vec<MomentSearchHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrSearchHit {
    pub video_id: String,
    pub video_title: String,
    pub project_id: String,
    pub timestamp_sec: f64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentSearchHit {
    pub video_id: String,
    pub video_title: String,
    pub project_id: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub kind: String, // "timeline" | "highlight" | "detail"
    pub title: String,
    pub snippet: String,
}
```
