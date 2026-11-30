# 04 · 前端架构、视觉规范、双语与动效手册

> 视觉还原真源：[`docs/prototype/videoscan-v1-prototype.html`](./prototype/videoscan-v1-prototype.html)。执行 Agent 应确保最终桌面端在配色、间距、层级、字体与动效上与该原型高度一致。

---

## 1. Design Tokens（深色暗房 / 浅色纸白 / 跟随系统）

在 `src/styles/tokens.css` 中通过 `<html data-theme="dark" | "light">` 控制双套主题，选择 `"system"` 时监听 `window.matchMedia('(prefers-color-scheme: light)')` 动态更新：

```css
:root, [data-theme="dark"] {
  --bg-app: #0a0d14;
  --bg-titlebar: #080b11;
  --bg-rail: #0d111a;
  --bg-panel: #111622;
  --bg-card: #161d2d;
  --bg-elev: #1d263b;
  --bg-input: #0d121d;
  --bg-hover: rgba(255, 255, 255, 0.048);
  --border: #222d42;
  --border-strong: #324262;
  --text: #eaf0fa;
  --text-muted: #94a3b8;
  --text-dim: #64748b;
  --accent: #38bdf8;
  --accent-2: #818cf8;
  --accent-soft: rgba(56, 189, 248, 0.14);
  --amber: #f59e0b;
  --amber-soft: rgba(245, 158, 11, 0.16);
  --emerald: #10b981;
  --emerald-soft: rgba(16, 185, 129, 0.15);
  --rose: #f43f5e;
  --rose-soft: rgba(244, 63, 94, 0.15);
  --violet: #a78bfa;
  --violet-soft: rgba(167, 139, 250, 0.16);
}

[data-theme="light"] {
  --bg-app: #f3f6fb;
  --bg-titlebar: #e5ecf6;
  --bg-rail: #edf2f9;
  --bg-panel: #ffffff;
  --bg-card: #ffffff;
  --bg-elev: #f1f5fb;
  --bg-input: #f8fafd;
  --bg-hover: rgba(15, 23, 42, 0.045);
  --border: #dfe6f1;
  --border-strong: #c4d0e4;
  --text: #0f172a;
  --text-muted: #475569;
  --text-dim: #7c8ca3;
  --accent: #0284c7;
  --accent-2: #4f46e5;
  --accent-soft: rgba(2, 132, 199, 0.11);
  --amber: #d97706;
  --amber-soft: rgba(217, 119, 6, 0.12);
  --emerald: #059669;
  --emerald-soft: rgba(5, 150, 105, 0.12);
  --rose: #e11d48;
  --rose-soft: rgba(225, 29, 72, 0.11);
  --violet: #7c3aed;
  --violet-soft: rgba(124, 58, 237, 0.11);
}
```

- 紧凑模式（`data-density="compact"`）：将卡片 padding、列表行高与网格间距统一缩放约 15%。
- 减弱动画（`data-reduce-motion="true"` 或系统 `prefers-reduced-motion: reduce`）：关闭所有循环脉冲/激光扫描动画，仅保留基础状态过渡。

---

## 2. 品牌图标重绘规范（SVG + Desktop `.ico` / `.png`）

- 视觉元素：**蓝紫渐变圆角底框（`#0ea5e9 → #4f46e5 → #7c3aed`）+ 白色四角取景框 + 居中播放三角核 + 青金渐变斜向激光扫描线 + 右上角暖黄四芒 AI 星芒（`#fde047`）**。
- 精确 SVG 源码直接取自 `docs/prototype/videoscan-v1-prototype.html` 中的 `<svg viewBox="0 0 64 64">`：
  - 前端提取为 `<BrandLogo size={24} />` 复用在标题栏、引导弹窗与关于页。
  - 桌面打包图标需基于同一矢量风格重新绘制高分辨率（`512×512` 源图缩放）覆盖 `src-tauri/icons/32x32.png`、`128x128.png`、`128x128@2x.png`、`icon.ico`（包含 `16/32/48/64/128/256` 多分辨率层）。

---

## 3. 无边框自定义桌面标题栏实现（Tauri 2）

1. 在 `src-tauri/tauri.conf.json` 的主窗口配置加入：
   ```json
   "decorations": false
   ```
2. 在 `src-tauri/capabilities/default.json` 补充窗口控制权限：
   - `core:window:allow-minimize`
   - `core:window:allow-toggle-maximize`
   - `core:window:allow-close`
   - `core:window:allow-start-dragging`
   - `core:window:allow-hide`
3. 标题栏 `<header className="titlebar" data-tauri-drag-region>`：
   - 所有可点击按钮与搜索触发框必须禁用拖拽冲突或独立事件处理，避免点击无响应。
   - 双击标题栏空白处调用 `getCurrentWindow().toggleMaximize()`。
   - 版本徽标 `.version-pill` 保持 `9.5px` 小巧风格，仅显示 `v1.0`。
   - 居中搜索框 `width: 440px; max-width: 38vw; height: 32px`，内部 `.kbd` 必须设 `white-space: nowrap; flex-shrink: 0;` 彻底杜绝字符换行堆叠。

---

## 4. 前端目录与组件拆分规范（严禁单文件巨石）

```text
src/
├── main.tsx
├── App.tsx                             # 根布局、全局事件监听、快捷键路由、弹窗托管
├── api.ts                              # 全量 Tauri IPC 强类型封装
├── types.ts                            # 与 Rust models.rs 1:1 对应的 TS 类型
├── i18n/
│   ├── index.ts                        # useI18n() Hook + t(key, vars?)
│   ├── zh-CN.ts                        # 完整简体中文词条
│   └── en-US.ts                        # 完整英文词条
├── styles/
│   ├── tokens.css                      # 深/浅主题、紧凑密度、减弱动画变量
│   └── app.css                         # 布局、组件与 4 阶段处理动效样式
└── components/
    ├── common/
    │   ├── BrandLogo.tsx
    │   ├── Titlebar.tsx                # 无边框标题栏 + 居中搜索入口 + 窗口控制
    │   ├── IconRail.tsx                # 左侧 6 项主导航
    │   ├── VideoCard.tsx               # 复用视频卡片（含悬停刷帧预览 Hover Scrubbing）
    │   ├── Lightbox.tsx                # 通用图片放大灯箱
    │   └── OnboardingModal.tsx         # 首次 3 步引导向导
    ├── search/
    │   └── GlobalSearchView.tsx        # 独立全局搜索中心（全部 / 视频 / OCR / 时间片段）
    ├── library/
    │   ├── ProjectSidebar.tsx          # 快捷视图 + 虚拟项目 + 本地目录树
    │   └── ProjectBrowser.tsx          # 项目英雄栏 + 拖拽导入区 + 视频网格/列表
    ├── studio/
    │   ├── VideoStudio.tsx             # 单视频顶栏 + 5 模式容器（快捷键 1~5）
    │   ├── TimelinePlayerMode.tsx      # 模式 1：真实 <video> + 多轨时间轴 + 右/下剧情列表 + 无损剪出
    │   ├── OverviewReportMode.tsx      # 模式 2：终版档案 + 可编辑标签 + OCR 跳播
    │   ├── ProcessInspectorMode.tsx    # 模式 3：5 步输入/Prompt/原始JSON + 淘汰帧 + Diff 高亮对比
    │   ├── FrameGalleryMode.tsx        # 模式 4：全部/热段/细节/淘汰帧画廊 + 设为封面
    │   └── AskVideoMode.tsx            # 模式 5：多轮视频追问 + [MM:SS] 可点击跳播
    ├── tags/
    │   ├── TagsExplorerView.tsx        # 独立标签中心（项目筛选 + AND/OR 多选）
    │   └── MergeTagsModal.tsx          # 同义标签合并弹窗
    ├── queue/
    │   ├── TaskQueueView.tsx           # 并发槽位监控 + 上移/下移可调序队列列表
    │   └── ProcessingAnimStage.tsx     # 4 阶段处理过程亮点动效舞台
    ├── prompts/
    │   └── PromptStudioView.tsx        # 提示词工坊 + 自定义预设增删导入导出
    └── settings/
        ├── SettingsLayout.tsx          # 左侧 7 项二级导航容器
        ├── GeneralSettings.tsx         # 通用与外观（语言/主题/密度/动效/关闭行为）
        ├── ProvidersSettings.tsx       # 🔌 供应商管理（独立增删/模型拉取/测速）
        ├── RoutingSettings.tsx         # 🧠 阶段模型分配（4 阶段独立路由，与供应商联动）
        ├── PickerSettings.tsx          # 抽帧与大图引擎 + 实时费用估算器
        ├── ConcurrencySettings.tsx     # 任务与并发控制
        ├── DepsSettings.tsx            # FFmpeg 国内源测速与一键安装进度
        └── StorageSettings.tsx         # 数据存储目录设置/迁移 + 空间统计与清理
```

---

## 5. 关键交互与亮点动效实现细则

### 5.1 视频卡片悬停刷帧预览（`VideoCard.tsx`）
- 当 `video.extraction?.frames` 非空时，抽样选取最多 12 张均匀分布的帧路径（通过 `convertFileSrc` 转 URL，使用懒加载与内存图片预缓存）。
- `onMouseMove` 计算相对横向比例 `ratio = (clientX - rect.left) / rect.width`，即时切换对应帧图并更新底部进度条宽度与悬浮时间胶囊 `MM:SS / TOTAL`。
- `onMouseLeave` 恢复 `coverPath`（若无封面则取第 1 帧或美观渐变占位图）。

### 5.2 处理过程 4 阶段亮点动效（`ProcessingAnimStage.tsx`）
绑定真实后端 `pipeline-progress` 事件（同时保留「演示动效」测试按钮方便无任务时体验）：
1. **阶段 1（激光扫帧）**：垂直青金渐变扫描光束（`@keyframes scanSweep`）平滑扫过缩略图容器；每收到带 `previewFramePath` 的进度事件，真实抽出的帧缩略图以弹性缩放（`@keyframes popIn`）落入胶片格。
2. **阶段 2（总览拼合）**：节点连线高亮点亮，已抽出帧依次点亮汇入迷你拼图格，完成后展示真实总览大图缩略预览。
3. **阶段 3（AI 聚焦细看）**：在当前正在分析的片段区域叠加紫罗兰色呼吸脉冲取景框（`@keyframes reticlePulse`），动态显示 `activeSegment.label` 与时间区间（如 `02:18 ~ 02:34`）以及实时识别到的文字胶囊。
4. **阶段 4（细节融合写回）**：节点切换为翡翠绿高光，实时展示融合后的新增描述片段与弹出的新标签胶囊。

### 5.3 过程透视的词级 Diff 高亮（`ProcessInspectorMode.tsx`）
- 实现轻量纯 TypeScript 中文按句/短语 LCS（最长公共子序列）Diff 算法（无需引入重型第三方库），对比 `overview.overallSummary` 与 `enriched.enrichedSummary`，将二阶段新增或细化的短语用 `.diff-add`（翡翠绿底+下划线）醒目标出。

### 5.4 全局快捷键表
| 快捷键 | 行为 |
|---|---|
| `Ctrl + K` | 立即打开「全局搜索中心」并聚焦搜索输入框 |
| `Space` | 在单视频时间轴预览模式下播放/暂停视频（输入框聚焦时不拦截） |
| `←` / `→` | 在单视频时间轴预览模式下快退 / 快进 5 秒 |
| `1` ~ `5` | 在单视频工作台快速切换 5 种视图模式（输入框聚焦时不拦截） |
| `Escape` | 关闭灯箱或弹窗 |

### 5.5 双语国际化（i18n）
- 严禁在组件中散落硬编码未翻译文案；所有菜单、标题、按钮、表单标签、提示 Toast、状态徽标必须走 `t("...")`。
- 切换 `zh-CN` ↔ `en-US` 时全应用即时无刷新切换并持久化到设置。
