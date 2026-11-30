# VideoScan v1.0 · 本地优先视频视觉分析

**Tauri 2.12.x + Rust（Edition 2021）+ React 19 + TypeScript 5 + Vite 6**。保留原生自适应抽帧引擎，完整实现「总览 → 局部细看 → 融合 → 检索消费」工作流。不依赖 Python，不进行音频转写。

## 立即使用

- 直接运行：`src-tauri/target/release/videoscan.exe`
- 安装包：`src-tauri/target/release/bundle/nsis/VideoScan_1.0.0_x64-setup.exe`
- 完整验收、真实命令输出和边界说明：[交付报告](docs/06-DELIVERY-REPORT.md)。

首次启动按三步引导操作：

1. 检测 FFmpeg/FFprobe；缺失时从国内镜像安装到私有目录，或手动指定已有组件路径。
2. 添加 OpenAI 兼容供应商并测试连接，在「阶段模型分配」分别配置总览、细节、融合、追问。支持百炼、OpenRouter、OpenAI、SiliconFlow、Ollama 及自定义服务。
3. 选择数据目录并导入视频/文件夹。源视频不会被移动或修改；按项目组织并通过头尾指纹防重。

## 完整能力

- **本地抽帧**：帧差/分桶/稳定等待/质量检查/去重，5×5 总览图，淘汰帧及原因、封面与真实悬停刷帧。
- **媒体资产**：项目与目录树、文件夹同步、收藏、网格/列表、批量归类；跨项目标签 AND/OR 与同义合并。
- **五模式工作台**：真实视频与多轨跳播、可编辑成果、五步过程透视/实际 Prompt/原始 JSON/词级 Diff、帧画廊、带可点时间引用的多轮追问。
- **执行控制**：本地抽帧/API 双通道并发、持久队列、上移/下移/置顶、暂停/取消与阶段恢复；主动重跑和失败续跑不同，后者避免重复调用已完成阶段。
- **模型与提示词**：供应商/阶段路由分离、headers/模型拉取/延迟测试/费用，三套内置预设、自定义导入导出、项目绑定、三阶段 System/User Prompt 与真实 SSE 融合；也可零费用结构化融合。
- **本地数据**：SQLite WAL、旧库迁移、自定义数据根目录、安全迁移回滚、空间统计、保护报告/大图/封面的清理与 ZIP 备份。
- **桌面体验**：原型一致的无边框三栏、深/浅/系统主题、中英即时切换、减弱动画、托盘、三步引导。

## 数据、安全与兼容性

- `%APPDATA%/com.videoscan.desktop/bootstrap.json` 保存数据目录指针；业务库、产物、私有 FFmpeg 和备份都位于选定目录。
- API Key 保存在本地数据库配置中；备份同样可能包含密钥，请妥善保存，不要公开分享。
- 选择云模型时，总览图/细节帧与提示词会发送给所配置的供应商；使用本地 Ollama 可在本机处理。localhost/loopback 自动绕过代理。
- 无损剪出使用 `-c copy`，受源关键帧限制；Windows WebView2 的视频格式支持取决于容器/编码。MP4/H.264 已实测，不支持的源可通过系统播放器打开。
- 构建产物未签名，Windows 可能显示未知发布者提示。建议首次使用前在设置中确认数据目录与模型单价。

## 开发与验收

Windows 构建需要 Node.js 20+、pnpm、Rust MSVC 工具链、Visual Studio C++ Build Tools/Windows SDK；桌面运行需要 WebView2。

```powershell
pnpm install
pnpm tauri dev

pnpm build
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
node src/components/studio/verify-studio.mjs
.\node_modules\.bin\tauri.cmd build --bundles nsis
```

Rust 全量验收使用真实 FFmpeg/FFprobe，请保证测试时可以从 PATH 调用二者。开发/隔离验收可通过环境变量 `VIDEOSCAN_APP_DATA_DIR` 指定单独的 bootstrap 根目录；正常启动不必设置。

产品规格按 [执行总纲](docs/00-EXECUTION-PLAN.md) 至 [验收清单](docs/05-ACCEPTANCE-AND-REVIEW-CHECKLIST.md) 阅读，视觉/交互真源为 [定稿原型](docs/prototype/videoscan-v1-prototype.html)。
