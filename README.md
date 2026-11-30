# VideoScan v1.1 · 本地优先视频视觉分析

**Tauri 2.12.x + Rust（Edition 2021）+ React 19 + TypeScript 5 + Vite 6**。保留原生自适应抽帧引擎，完整实现「总览 → 局部细看 → 融合 → 检索消费」工作流。不依赖 Python，不进行音频转写。

## 立即使用

- 直接运行：`src-tauri/target/release/videoscan.exe`
- 安装包：`src-tauri/target/release/bundle/nsis/VideoScan_1.1.0_x64-setup.exe`
- 完整验收、真实命令输出和边界说明：[v1.1 交付报告](docs/10-V1.1-DELIVERY-REPORT.md)（[v1.0 历史报告](docs/06-DELIVERY-REPORT.md)）。

首次启动按三步引导操作：

1. 检测 FFmpeg/FFprobe；缺失时从国内镜像安装到私有目录，或手动指定已有组件路径。
2. 添加 OpenAI 兼容供应商并测试连接，在「阶段模型分配」分别配置总览、细节、融合、追问。支持百炼、OpenRouter、OpenAI、SiliconFlow、Ollama 及自定义服务。
3. 选择数据目录并导入视频/文件夹。源视频不会被移动或修改；按项目组织并通过头尾指纹防重。

## 完整能力

- **本地抽帧**：帧差/分桶/稳定等待/质量检查/去重，5×5 总览图，淘汰帧及原因、封面与真实悬停刷帧。
- **媒体资产**：项目与目录树、快速后台封面、文件夹同步、收藏、网格/列表、筛选后全选、批量归类/删除、自定义目录右键；运行队列不阻塞无关视频删除。跨项目标签 AND/OR 与同义合并，标签页严格排除无标签视频。
- **五模式工作台**：真实视频与多轨跳播、可编辑成果、五步过程透视/实际 Prompt/原始 JSON/词级 Diff、帧画廊、带可点时间引用的多轮追问。
- **执行控制**：本地抽帧/API 双通道并发、持久队列、上移/下移/置顶、暂停/取消与阶段恢复；主动重跑和失败续跑不同，后者避免重复调用已完成阶段。
- **模型与提示词**：供应商/阶段路由分离、headers/模型拉取/延迟测试/费用，三套内置预设、自定义导入导出、项目绑定、三阶段 System/User Prompt 与真实 SSE 融合；也可零费用结构化融合。
- **定时分析**：任务队列 → 定时分析；支持跨午夜星期规则、范围/排序、夜间专属模型和并发、视频/Token/估算费用护栏、连续失败熔断、立即试跑及运行历史。到窗或达预算后先完成当前付费调用、保存阶段成果，再暂停；手动立即停止会取消在途请求。
- **运行诊断**：设置 → 错误分析；完整根因、分类与修复跳转、每日轮转 JSONL、脱敏诊断 ZIP。包括未保存供应商草稿的凭据也会脱敏，诊断包不含数据库或备份。
- **软件更新**：设置 → 软件更新；官方/国内镜像/自定义 manifest、版本比较、下载进度和取消、SHA-256 及安装前重验。默认仓库是占位配置，正式使用须设置真实发布仓库或 HTTPS 清单；检查失败不会误报为最新。
- **本地数据**：SQLite WAL、旧库迁移、自定义数据根目录、安全迁移回滚、空间统计、保护报告/大图/封面的清理与 ZIP 备份。
- **桌面体验**：原型一致的无边框三栏、深/浅/系统主题、中英即时切换、减弱动画、托盘、三步引导。

## 数据、安全与兼容性

- `%APPDATA%/com.videoscan.desktop/bootstrap.json` 保存数据目录指针；业务库、产物、私有 FFmpeg 和备份都位于选定目录。
- API Key 保存在本地数据库配置中；备份同样可能包含密钥，请妥善保存，不要公开分享。
- 选择云模型时，总览图/细节帧与提示词会发送给所配置的供应商；使用本地 Ollama 可在本机处理。localhost/loopback 自动绕过代理。
- 无损剪出使用 `-c copy`，受源关键帧限制；内置本地 Range 视频流支持拖动，HEVC 10-bit 等不兼容编码可自动生成 H.264 720p 兼容代理，期间保留封面/关键帧及系统播放器兜底。
- 定时分析要求应用保持运行（不负责开机或唤醒电脑）；建议启用关闭到托盘。预算基于供应商实际返回 usage 和配置单价，在途请求会温和完成，可能产生超额；缺少 usage/单价不能保证精确费用硬上限。
- 仅复制 `videoscan.exe` 不会复制数据、模型配置或视频；目标 Windows x64 仍需 WebView2 与 FFmpeg/FFprobe（可在应用内配置/安装）。
- 构建产物未签名，Windows 可能显示未知发布者提示。建议首次使用前在设置中确认数据目录与模型单价。

## 开发与验收

Windows 构建需要 Node.js 20+、pnpm、Rust MSVC 工具链、Visual Studio C++ Build Tools/Windows SDK；桌面运行需要 WebView2。

```powershell
pnpm install
pnpm tauri dev

pnpm build
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
node src/verify-v11-ui.mjs
node src/components/studio/verify-studio.mjs
.\node_modules\.bin\tauri.cmd build --bundles nsis
```

Rust 全量验收使用真实 FFmpeg/FFprobe，请保证测试时可以从 PATH 调用二者。开发/隔离验收可通过环境变量 `VIDEOSCAN_APP_DATA_DIR` 指定单独的 bootstrap 根目录；正常启动不必设置。

v1.1 增量规格按 [稳定性修复](docs/07-V1.1-AUDIT-AND-STABILITY-FIX-SPEC.md)、[新功能](docs/08-V1.1-NEW-FEATURES-SPEC.md)、[执行与验收](docs/09-V1.1-EXECUTION-AND-ACCEPTANCE-CHECKLIST.md) 顺序阅读。

原产品规格按 [执行总纲](docs/00-EXECUTION-PLAN.md) 至 [验收清单](docs/05-ACCEPTANCE-AND-REVIEW-CHECKLIST.md) 阅读，视觉/交互真源为 [定稿原型](docs/prototype/videoscan-v1-prototype.html)。
