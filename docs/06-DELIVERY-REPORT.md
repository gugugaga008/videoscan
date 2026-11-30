# VideoScan v1.0 · 交付与验收报告

## 1. 交付产物

- 便携程序：`src-tauri/target/release/videoscan.exe`（19,539,968 bytes，约 18.64 MiB）
- NSIS 安装包：`src-tauri/target/release/bundle/nsis/VideoScan_1.0.0_x64-setup.exe`（5,153,513 bytes，约 4.91 MiB）
- SHA256 与精确大小：[`verification/artifacts.json`](./verification/artifacts.json)。构建产物被 `.gitignore` 排除，不提交到仓库。
- 运行时需要 Windows WebView2；FFmpeg/FFprobe 支持手动路径、数据目录私有安装、系统 PATH 依次发现。未配置供应商时先按三步引导完成配置。

## 2. 严格版本与工程约束

实际安装/锁定版本：Rust Edition 2021、Tauri Rust `2.12.7`、`@tauri-apps/api 2.12.5`、`@tauri-apps/cli 2.12.6`、React `19.3.1`、TypeScript `5.9.3`、Vite `6.4.6`。

- Rust Tauri 固定 `~2.12.0`，API/CLI 同样固定 `~2.12.0`；应用版本统一 `1.0.0`。
- 保留原生 frame_picker 的帧差、分桶、稳定等待、排名、质量过滤、去重、总览合成与 bitmap_font；增强部分增量接入。
- FFmpeg/FFprobe 全部通过无窗口命令包装；HTTP 使用 rustls，并对 localhost/loopback 精确 `.no_proxy()`。
- SQLite bundled + WAL；旧库/旧 JSON 可兼容迁移；没有引入 Python 运行时、OpenSSL 系统依赖、音频转写或 ASR。
- 备份含供应商配置/API Key，应与数据库一样按敏感本地数据保存。

## 3. 里程碑提交

| 里程碑 | 提交 | 内容及阶段验收 |
|---|---|---|
| M1 | `d29c935` | 数据模型、项目/供应商/标签/队列/聊天/预设持久化、bootstrap、安全迁移、备份与清理；11 项数据测试通过 |
| M2 | `43ef09f` | 双通道队列、取消、断点续跑、淘汰帧与封面、重试、镜像安装器、剪出、追问；27 项 Rust 测试通过 |
| M3 | `6d05bfa` | 全量 IPC、无边框标题栏与托盘、原型 SVG 品牌图标、窗口权限；cargo check 0 warning/0 error |
| M4 | `d0e9c23` | 原型三栏、双主题与双语、搜索/媒体库/标签/队列/提示词/七分区设置/引导；pnpm build 通过 |
| M5 | 本报告所在提交 | 单视频五模式、原生 JSON/原帧导出、SSE 融合、项目提示词真实绑定、显式重跑与恢复区分、完整验收及 NSIS 打包 |

## 4. 必跑命令与真实结果

以下均在仓库根目录运行，最终退出码均为 **0**。完整、去 ANSI 控制符的真实输出保存在 [`docs/verification/`](./verification/)；不是预期输出或手写模拟日志。

### `pnpm build`

- TypeScript 严格检查无错误；Vite 成功转换 1,684 个模块。
- 主 JS 426.68 kB，工作台 92.19 kB、设置页 23.69 kB，按需加载，无大块体积警告。
- 完整日志：[`pnpm-build.txt`](./verification/pnpm-build.txt)。

### `cargo test --manifest-path src-tauri/Cargo.toml`

```text
running 29 tests
...
test result: ok. 29 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 10.24s
```

- 原有六项测试保留且通过；新增 23 项，覆盖 `05` 第 2 节全部七类要求。
- main 测试目标和 Doc-tests 均退出 0，无跳过的测试、无 warning。
- 完整日志：[`cargo-test.txt`](./verification/cargo-test.txt)。

### `cargo check --manifest-path src-tauri/Cargo.toml`

```text
Checking videoscan v1.0.0
Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.97s
```

- 0 warning、0 error；完整日志：[`cargo-check.txt`](./verification/cargo-check.txt)。

### `.\node_modules\.bin\tauri.cmd build --bundles nsis`

```text
Finished `release` profile [optimized] target(s) in 25.37s
Built application at: E:\tools\videoScan\src-tauri\target\release\videoscan.exe
Running makensis to produce ...\VideoScan_1.0.0_x64-setup.exe
Finished 1 bundle at:
  ...\VideoScan_1.0.0_x64-setup.exe (4.91 MiB)
```

- 完整日志：[`nsis-build.txt`](./verification/nsis-build.txt)。
- 使用最终 release 程序启动真实桌面窗口并操作 IPC、原生最大化/还原、引导和重跑，不只检查文件存在。
- 没有静默安装到系统或覆盖用户已有安装；未执行代码签名，因此发布时 Windows 可能显示未知发布者提示。

### 补充前端行为测试

`node src/components/studio/verify-studio.mjs`：9 项通过，涵盖时间戳、引用、范围、片段校验、播放重叠片段选择、中文/英文 LCS Diff、长文本保护及双语词条一致性。

日志：[`studio-checks.txt`](./verification/studio-checks.txt)。

## 5. Rust 自动化覆盖与边界

| `05` 要求 | 实际覆盖 |
|---|---|
| 存储目录/迁移/清理保护 | bootstrap、跨目录复制与哈希校验、产物/manifest 路径改写、失败回滚、旧目录保留、新库携带配置、只删中间帧、保护自定义封面、拒绝越界删除 |
| 头尾指纹 | 相同路径重复、同内容副本跳过、原路径消失后的重定位、原分析成果保留 |
| 项目与标签 | 多项目隔离、AND/OR、手动移除 AI 标签不回弹、合并/重命名/删除后关系表和搜索同步 |
| 队列/并发/取消/恢复 | 调序 up/down/top、重启恢复、外键清理、双通道锁独立、等待锁可取消、取消阻塞 FFmpeg stdout/HTTP body/退避、释放槽位、显式重跑标记持久化、失败阶段恢复 |
| 供应商/路由 | provider ID + model 解析、headers、价格计算、删除引用保护、429/503/超时重试、拉取模型与测速、loopback 绕代理 |
| FFmpeg/安装器 | 真实 FFmpeg 生成素材，真实 `-c copy` 剪出并由 FFprobe 检查时长；内存 ZIP 只提取两组件且忽略路径穿越条目 |
| E2E | 真抽帧、大图、封面、淘汰帧、三阶段实际 System/User Prompt、独立四路模型、token/费用、OCR/片段检索、追问与引用/聊天持久化、细节部分失败后仅补失败段、已完成成果不重复调用、失败重抽不损伤旧结果 |
| SSE 增强 | 跨网络分块的 UTF-8、真实增量回调、完成标记、usage 与模型名、已收到正文后不自动重放超时请求 |

## 6. `05` 第 3 节逐项自检

标记说明：**通过**为实现已检查，且相应自动化/桌面路径已验证；不是声称穷举所有输入组合、所有编解码器或所有供应商。

### A. 视觉与交互

- [x] 原型作为真源：直接抽取原型主题 Tokens 与基础样式，React 组件适配；真实窗口测得标题栏 **46px**、Icon Rail **68px**、次级栏 **244px**。
- [x] 自定义标题栏：拖拽区域、双击最大化、原生最小化/最大化/关闭、紧凑 `v1.0`、显眼搜索入口；实际检查 `Ctrl+K` 的 `white-space: nowrap`。
- [x] 六导航入口与运行数角标；设置入口沉底；全局搜索可自动聚焦并从 OCR/片段跳播。
- [x] 品牌与桌面图标同源原型 SVG；PNG 32/128/256/512，ICO 16/32/48/64/128/256。
- [x] 深/浅/系统主题、系统变更监听、密度与减弱动效；中英即时切换持久化；工作台词典检查及真实 English 设置页验证通过。

### B. 核心业务

- [x] 项目增删改/绑定预设、目录树、拖拽与目录导入/同步、指纹防重；项目预设已在实际 HTTP 请求中验证生效。
- [x] 视频卡片最多 12 张真实抽帧的横向刷帧、封面恢复、时间码与进度、收藏、菜单、网格/列表与批量操作。
- [x] 时间轴：真实本地 `<video>` asset 资源，倍速/快进退/键盘、热度/高光/细节轨、双向卡片同步、右/下布局、手动细节段与真实剪出。
- [x] 成果：标题/描述编辑、标签落库、OCR 点击跳播、亮点、MD/JSON/剪出导出。
- [x] 透视：五步、真实 System/User Prompt 与原始 JSON、总览图、质量淘汰帧、全字段片段编辑、词级 Diff。
- [x] 画廊：全部/Hot/细节/淘汰筛选、灯箱、跳播、保存原图、设为封面。
- [x] 追问：真实路由调用、视频视觉上下文/总览图/历史、可点时间引用、聊天读写与清空，使用全局 API 槽位。
- [x] 标签：项目/目录范围、AND/OR、排序、合并/重命名/删除。
- [x] 队列：双通道与实时槽位、持久化调序、暂停/取消真终止、断点续跑，状态流转锁防竞争；主动重跑与失败恢复明确区分。
- [x] 四阶段动效接入真实事件/抽帧/片段/流式融合；演示显著标明演示，尊重减弱动画。

### C. 七分区设置与引导

- [x] 七个独立设置分区均真实桌面渲染通过。
- [x] 供应商与阶段路由完全分开，编辑/新增/删除、models 拉取、延迟测试、headers、价格与四阶段分配。
- [x] FFmpeg 优先级探测、四个内置源/自定义 URL、并发 Range 测速、真实流式下载进度、解压校验与成对替换失败回滚。
- [x] 自定义数据根目录、迁移/新库两策略、空间统计、清理保护与一致性 ZIP 备份。
- [x] 首次三步引导和标题栏重开；最终 release 已实际切换环境/供应商/目录三步。

### D. 工程与 Git

- [x] 原有六项测试保留；抽帧核心保留；Windows 所有生产 FFmpeg/FFprobe 子进程使用 CREATE_NO_WINDOW。
- [x] loopback 请求 no_proxy、rustls，没引入 ASR/Python。
- [x] M1→M5 中文语义化分步提交；构建与运行时文件均忽略；`git diff --check` 通过。

## 7. 真实桌面联调证据及未外推的边界

- 用最终 release exe、实际 Tauri IPC、隔离的 `VIDEOSCAN_APP_DATA_DIR=<repo>/_tmp/desktop-qa` 进行操作，没有访问用户正式数据目录、没有注入假的视频档案到应用界面。
- FFmpeg 生成真实 10 秒 MP4；完成 8 张保留帧、3 张淘汰缩略图、封面、总览图和真实无损片段。实际 WebView 加载本地视频 duration=10，图片解码正常。
- UI 检查覆盖：布局尺寸、真实封面、五模式、七设置分区、中英/浅色、搜索聚焦、OCR/片段命中与 3 秒跳播。见 [`desktop-ui.txt`](./verification/desktop-ui.txt)。
- 原生 JSON/原帧导出、项目预设进入请求、只重做融合时细节不重复请求、真正 SSE、追问引用：[`desktop-actions.txt`](./verification/desktop-actions.txt)。
- 最终重建后的 exe 启动、主动重跑产生请求、原生最大化/还原、三步引导、JSON 导出：[`release-smoke.txt`](./verification/release-smoke.txt)。
- **模型测试使用明确标记的本地 OpenAI 兼容验收服务，只有测试服务的响应是确定性的。应用本身没有 Mock 业务数据或固定回答。没有用户提供的云供应商 Key，因此没有宣称验证外部付费模型的实际画面理解准确率。**
- FFmpeg 已在本机存在，未再次下载几百 MB；安装器的 ZIP 安全提取有自动化测试，完整在线下载能力代码已核对，但没有把未执行的远端下载说成实测成功。镜像可用性受网络/上游变化影响。
- HTML5 播放受 Windows WebView2 支持的容器/编解码器约束；MP4/H.264 实测通过，MKV/特殊编码可使用“打开原文件”交由系统播放器。无损剪出受源关键帧限制，起点可能有关键帧偏移，而非帧级重编码裁剪。
- NSIS 包未签名；未静默安装到用户系统。真实桌面验收、测试服务与调试进程已关闭，未将调试端口写进产品默认设置。

## 8. 主要文件清单

后端：`models.rs`、`store.rs`、`storage.rs`、`store_tests.rs`、`frame_picker.rs`、`vision_client.rs`、`pipeline.rs`、`runtime.rs`、`queue_manager.rs`、`ffmpeg_installer.rs`、`clip_exporter.rs`、`ask_video.rs`、`lib.rs`、`build.rs`、Tauri 配置/权限/品牌图标。

前端：`App.tsx`、`api.ts`、`types.ts`、`i18n/*`、`styles/*`、`components/common/*`、`library/*`、`search/*`、`tags/*`、`queue/*`、`prompts/*`、`settings/*`、`studio/*`（包含独立行为验证脚本）。旧 MVP 巨石组件已移除。
