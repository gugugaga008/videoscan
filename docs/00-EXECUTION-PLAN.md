# 00 · VideoScan v1.0 开发总纲与分阶段执行计划

> **适用对象**：接手开发 VideoScan v1.0 完整版的 AI Coding Agent 与人类审查者。  
> **UI 与交互真源（Single Source of Truth）**：[`docs/prototype/videoscan-v1-prototype.html`](./prototype/videoscan-v1-prototype.html)（已通过用户两轮评审与批注定稿）。

---

## 1. 产品目标与范围

将当前可运行的最小可用原型（MVP）升级为**商业级、本地优先的桌面视频视觉分析产品 `VideoScan v1.0`**，完整落地核心工作流：

```
视频 / 文件夹（按项目与目录组织，头尾指纹防重复）
  └─▶ [阶段 1] 原生 Rust 自适应抽帧器（保留现有核心算法，新增淘汰帧记录与封面生成）
        └─▶ [阶段 2] 合成总览大图（5×5 网格 + 高亮时间戳角标）
              └─▶ [阶段 3] 总览视觉模型（按「阶段模型分配」调用指定供应商，提示词可改）
                    ├─▶ 输出：总体描述 + 标签 + 时间线 + 精彩片段 + 待细看细节片段
                    └─▶ [阶段 4] 二次高精度抽帧（仅对选中/微调后的细节片段密抽并择优）
                          └─▶ [阶段 5] 细节精看模型 + 融合增强描述（Diff 对比 + SQLite 全文入库）
                                └─▶ 多视图消费：时间轴跳播 & 无损剪出 / 总览档案 / 过程透视 / 帧画廊 / 视频追问
```

### 明确不在 v1.0 范围内的事项（严禁越界实现）
- **不做音频轨道转写（Whisper / ASR）**：音频理解明确留到下一阶段（v1.1+），当前仅保留数据结构扩展性，不引入音频转写依赖或界面。

---

## 2. 技术栈与版本红线（必须严格遵守）

| 维度 | 强制要求 | 备注 |
|---|---|---|
| 桌面框架 | **Tauri 2.12.x**（`tauri 2.12.x` + `@tauri-apps/api ~2.12.0` + `@tauri-apps/cli ~2.12.0`） | 前后端 Tauri 主次版本必须严格对齐，避免 `tauri build` 版本不匹配报错 |
| 后端语言 | **Rust (Edition 2021)** | 严禁引入 Python 运行时依赖；抽帧、拼图、下载解压、并发调度、SQLite 全由 Rust 原生完成 |
| 前端框架 | **React 19 + TypeScript 5 + Vite 6** | `tsc --noEmit` 必须 0 错误；不引入笨重 UI 框架，延续轻量自定义 CSS Tokens 体系 |
| 本地数据库 | **SQLite (`rusqlite` with `bundled`)** | WAL 模式，自动兼容迁移已有 `videoscan.db` |
| HTTP / TLS | `reqwest` (`rustls-tls`) | 禁止引入 OpenSSL 系统依赖；`127.0.0.1 / localhost` 必须自动 `.no_proxy()` 绕过代理 |
| 包管理器 | `pnpm`（前端） / `cargo`（后端） | Windows 下子进程调用 `ffmpeg/ffprobe` 必须加 `CREATE_NO_WINDOW` |

---

## 3. 现有代码基线与保留/重构边界

当前仓库（`main` 分支）已有一套经过 6 项测试验证的可运行 MVP：

| 现有文件 | 处置策略 | 说明 |
|---|---|---|
| `src-tauri/src/frame_picker.rs` | **保留核心算法并增强** | 严禁破坏采样打分、分桶排名、等稳定选帧、质检、去重、拼图逻辑；**增量补充**：返回被质量过滤淘汰的帧列表（`rejected_frames`）、抽帧取消回调、生成视频封面图与悬停预览帧 |
| `src-tauri/src/bitmap_font.rs` | **保留** | 继续用于大图角标与底部标签渲染 |
| `src-tauri/src/vision_client.rs` | **重构升级** | 适配多供应商模型（`ProviderConfig` + `StageModelRoute`）、增加流式/取消支持（`CancellationToken`）、指数退避 429 重试、自定义 headers 与测速 |
| `src-tauri/src/store.rs` | **重构升级** | 升级 SQLite Schema 支持项目、标签表、任务队列持久化、多供应商、视频追问记录，并支持自定义数据存储目录与安全迁移 |
| `src-tauri/src/pipeline.rs` | **重构升级** | 接入双通道并发调度器、阶段级断点续跑、保存每步实际渲染 Prompt 与原始 JSON 供「过程透视」展示、记录消耗 Token 与预估费用 |
| `src-tauri/src/lib.rs` | **重构升级** | 注册全部新版 Tauri Commands、托管队列引擎、窗口控制与托盘行为、新插件（如需要） |
| `src/*` | **全面按原型重构** | 完整对齐 `docs/prototype/videoscan-v1-prototype.html` 的三栏桌面架构、自定义标题栏、双色主题、中英双语与 5 大页面 |
| `src-tauri/icons/*` | **重绘替换** | 按 `04-FRONTEND-UI-AND-ANIMATION-SPEC.md` 中的新版品牌 Logo SVG 重新生成高清晰多尺寸 PNG 与 `.ico` |

---

## 4. 文档导航

1. [`01-PRODUCT-PRD.md`](./01-PRODUCT-PRD.md) —— 全部页面、功能、交互细节与边界规则
2. [`02-DATA-AND-STORAGE-SPEC.md`](./02-DATA-AND-STORAGE-SPEC.md) —— SQLite 表结构、目录结构、数据迁移与前后端类型契约
3. [`03-RUST-BACKEND-AND-IPC-SPEC.md`](./03-RUST-BACKEND-AND-IPC-SPEC.md) —— Rust 模块拆分、Tauri Commands/Events 全量接口、并发引擎与 FFmpeg 国内源安装器
4. [`04-FRONTEND-UI-AND-ANIMATION-SPEC.md`](./04-FRONTEND-UI-AND-ANIMATION-SPEC.md) —— Design Tokens、组件树、双语 i18n、无边框标题栏、悬停刷帧与 4 阶段处理动效
5. [`05-ACCEPTANCE-AND-REVIEW-CHECKLIST.md`](./05-ACCEPTANCE-AND-REVIEW-CHECKLIST.md) —— 自测命令、必测项与审查清单

---

## 5. 分阶段执行里程碑（支持串行或拆单并行）

| 阶段 | 名称 | 核心交付物 | 依赖 | 验收标准 |
|---|---|---|---|---|
| **M1** | 数据层与存储目录引擎 | `models.rs`、`store.rs` 新版 DDL 与迁移逻辑、自定义数据目录切换与安全迁移、头尾指纹 `edge_hash`、中间帧清理与备份导出 | 无 | `cargo test` 数据层单测全通过 |
| **M2** | Rust 后端能力扩展 | `frame_picker.rs`（淘汰帧+取消+封面）、`vision_client.rs`（多供应商+重试）、`queue_manager.rs`（双通道并发+上移下移+断点续传）、`ffmpeg_installer.rs`（国内源测速+一键安装）、`clip_exporter.rs`（无损剪出）、`ask_video.rs`（视频追问） | M1 | `cargo test` 全部单测 + E2E 集成测试通过 |
| **M3** | Tauri Commands 与窗口配置 | `lib.rs` 全量 IPC 命令、事件推送、`tauri.conf.json` 无边框自定义标题栏配置（`decorations: false`）与 capabilities 权限、新版品牌图标 `.ico`/`.png` | M2 | `cargo check` 0 警告 0 错误 |
| **M4** | 前端基础架构与五大主页面 | Design Tokens（深/浅/系统）、i18n（中/英）、自定义标题栏、Icon Rail、全局搜索中心、媒体库（项目+目录树+拖拽+悬停刷帧）、标签中心、任务队列（含上移下移与 4 阶段动效）、提示词工坊、7 分区设置中心、首次 3 步引导 | M3 | `pnpm build` 0 错误 |
| **M5** | 单视频 5 模式与联调打包 | 时间轴真实 `<video>` 播放器（跳播+高亮同步+无损剪出）、总览成果、过程透视（含 Diff 高亮与淘汰帧）、帧画廊（设为封面）、视频追问；全量测试 + `tauri build --bundles nsis` 打包 | M4 | 生成可用便携 `exe` 与 NSIS 安装包，全部自检项打钩 |

---

## 6. Git 提交与代码卫生规范

- **提交语言**：全部使用**简洁清晰的中文语义化提交**（`feat(backend): ...`、`feat(ui): ...`、`refactor(store): ...`、`test: ...`、`chore: ...`）。
- **按里程碑分步提交**：每个 Milestone 验收通过后做一次清晰提交，禁止把全部改动揉成一个巨型提交。
- **严禁提交运行时与构建产物**：确保 `node_modules/`、`dist/`、`src-tauri/target/`、`_tmp/`、`*.db*` 不被纳入版本控制。
- **完工回报**：执行完成后，必须按 [`05-ACCEPTANCE-AND-REVIEW-CHECKLIST.md`](./05-ACCEPTANCE-AND-REVIEW-CHECKLIST.md) 附上真实运行日志、变更文件清单与自检结果，以便审查。
