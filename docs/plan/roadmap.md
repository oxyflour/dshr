# Rust Agent Framework 开发计划

跨里程碑的版本变更按 [UC 上游兼容性计划](upstream-compatibility.md) 对照。候选版本通过全部检查并经评审后才可更新产品锁定基线。

`planned` · [框架提案](../proposal/0001-framework-direction.md) · [运行时和兼容规格](../spec/0001-runtime-and-compatibility.md) · [M0 进度](../progress/m0.md)

先做能从 CLI 运行的 Rust Core 和 DSH 后端兼容，再交付 GPUI Desktop 和桌面插件兼容，最后稳定原生模块规范并批量迁移。M0 和 M1 保留可用的兼容路径，作为 M2 行为对照和回退入口。

M0 按首批性能基线和混合运行的兼容验证重估工期。按一位全职 Rust 工程师计算，M1 初估 5–7 周，M2 初估 6–9 周。Windows x64 作为首个验收平台，macOS 构建验证纳入 M1.1。

## M0 Rust Core 与 DSH 内置后端插件

`done` · Windows x64 · 2026-12-05。R-83 于 2026-12-01 通过验收，共享 Cordis 宿主和按需启动随后在新解包构建中复验通过。[收尾复核](../progress/m0.md#m0-windows-x64-收尾复核) · [R-83 验收](../progress/m0.md#m0-windows-x64-验收) · [同机性能复核](../progress/m0-performance.md#m0-收尾构建复测)

交付可试用的 Rust CLI、Node 兼容执行器、关键性能路径的 Rust 实现和逐项兼容矩阵。[性能优先提案](../proposal/0004-m0-performance-first.md)

| 任务 | 依赖 | 产出 |
| --- | --- | --- |
| `M0.1` 锁定基线与贯通验证 | 启动项 | 固定一个能复现的 DSH release。列出目标 Base 有效插件图和默认启用范围。跑通一个未修改的上游后端插件及一个与会话或工具事件交互的用例，核对 Cordis 注入、同步 hook、卸载与 Rust↔Node 调用路径。 |
| `M0.2` 实现 Core 纵向用例 | `M0.1` 的边界验证 | 建 Cargo workspace 和 CLI，贯通脚本化模型、流式回合、一个实际模型适配器、工具调度、取消、授权和持久化。Core 提供可供桌面复用的命令、事件及恢复接口。 |
| `M0.3` 扩展 Base 插件兼容 | `M0.1`、`M0.2` 的工具和会话契约 | 支持锁定 profile 的配置组合、原包注册与清理、调用超时、重启恢复。逐项验证 M0 清单，优先完成模型、会话和工具链依赖。 |
| `M0.4` 完成持久化与性能热点迁移 | `M0.1`、`M0.2`、`M0.3`，后续批次依据 `M0.5` 基线 | 先完成 `session-persistence-jsonl`，随后按测得的端到端收益和依赖排序。逐项记录原生或 Node 路径、行为对照和回退验证。[迁移计划](m0-native-migration.md) |
| `M0.5` 建立回归与基准 | `M0.2` 后测基线，逐批验证 `M0.4` | 在同一机器运行锁定 DSH 与混合 CLI，保存原始样本、功能等价证据和瓶颈归因。CI 用脚本化模型复现，另做真实模型的端到端检查。 |

CLI 能完成会话、流式对话、工具调用与取消，重启能恢复历史时才可验收。试用构建以混合模式运行。迁移的能力要通过同一套行为、数据及回退用例，保留在 Node 的能力以原包兼容验收。按兼容矩阵说明默认路径、配置条件和已知差异，附使用说明及与锁定 DSH 的性能对照。[运行时验收要求](../spec/0001-runtime-and-compatibility.md)

`M0.3` 的 Headless 命名入口补充按 S-0001 0.257-draft 的 C-12、C-13 验收。用锁定版相同参数对照文本、JSON 事件、stdin、恢复和错误退出，并复验既有子命令的 JSON profile。[Headless 规格](../spec/0001-runtime-and-compatibility.md#m03-headless-一次性执行)

## M1-RT 桌面运行时收敛

优先执行 [P-0009](../proposal/0009-desktop-runtime-ownership.md) 与 [S-0001 0.371-draft D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界)。下列任务完成前不能以旧架构的行为对照关闭 M1。

| 任务 | 状态 | 依赖 | 交付与完成条件 |
| --- | --- | --- | --- |
| M1-RT-01 | done | D-06 | 分离 React 实例和进程传输，验证同一运行时并存、销毁及迟到事件隔离，建立防止扩增进程的检查。[验证记录](../progress/m1.md#m1-rt-01-实例隔离与进程边界检查) |
| M1-RT-02 | done | RT-01 | 嵌入 JS 引擎，Rust 专用线程驱动原版组件和 GPUI 事件，移除全部独立 React 进程。[7/7 验证记录](../progress/m1.md#m1-rt-02-七类界面进程内运行) |
| M1-RT-03 | done | RT-01 | Core 统一选择服务实现和授权范围。完成动态装配、跨语言依赖注入和卸载，再把回合、侧栏与全局页面切到同一入口。移除官方 Host、监督进程和副本，覆盖按需和回退。[启动和菜单验证](../progress/m1.md#m1-rt-03-启动和菜单直连-core) · [服务装配与进程审计](../progress/m1-rt-03-audit.md) · [产品移除旧宿主](../progress/m1.md#m1-rt-03-产品移除旧宿主) · [装配与恢复验收](../progress/m1-rt-03-audit.md#2026-12-13-装配与恢复验收) |
| M1-RT-04 | done | RT-02、RT-03 | 按 D-07.4 验证全过程和原版行为对照，普通启动仅一个进程，提交计时、内存与进程证据。[验证汇总与未对齐项](../progress/m1.md#m1-rt-04-运行时验证汇总) |

## M1 GPUI Desktop 与 DSH 桌面插件

`M1.4-DIST-01` · `done` · [P-0015](../proposal/0015-webview2-and-dist-trimming.md) · [S-0001 `0.376-draft`](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [验证记录](../progress/m1.md#m14-dist-01--2026-12-25) · 新增 `[profile.dist]`（`lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`），以系统 WebView2（`webview2-com = "=0.39.1"` 静态链接 `WebView2LoaderStatic.lib`）替换随包 CEF / `kurogane`（仅服务于无特权外部 `sidebar-browser`），并升级 MSI CAB 压缩为 `LZX:21`（`dshr.exe` `64.90 → 47.23 MB`，未压缩 `1083.7 → 658.53 MB`，`.zip` `395.2 → 214.41 MB`，`.7z` `137.27 MB`）。

`M1.3-CL-01` · `done` · [P-0014](../proposal/0014-standalone-css-layout-engine.md) · [S-0004](../spec/0004-css-layout-engine.md) · [验证记录](../progress/m1.md#m13-cl-01--m13-cl-02--2026-12-23) · 路线 1 独立 CSS Layout 模块基座：补齐提案与规格文档，加固 `compat-gap-audit.mjs` 全小写哈希与前缀切片漏报，新建零 UI 依赖的 `crates/css-layout`（复用 `taffy 0.9.0` 的 `flexbox`/`grid`/`block_layout`/`calc`）与 44 用例测试套件，拆分 `crates/desktop/compat/react-css-layout.mjs` 并补齐单测。

`M1.3-CL-02` · `done` · [P-0014](../proposal/0014-standalone-css-layout-engine.md) · [S-0004](../spec/0004-css-layout-engine.md) · [验证记录](../progress/m1.md#m13-cl-01--m13-cl-02--2026-12-23) · 依赖 `M1.3-CL-01`。在 `crates/desktop/src/react_css_layout.rs` 实现 GPUI 自定义 `CssLayoutElement` 接入 `Surface::render_on_inner`，补齐隐藏 GPUI 窗口真实排版集成测试；清退 `react-trajectory.mjs` 首批冗余布局覆写并收紧审计门禁；重建内嵌 bundle 并通过全量验证。

`M1.3-CL-03` · `done` · [P-0014](../proposal/0014-standalone-css-layout-engine.md) · [S-0004](../spec/0004-css-layout-engine.md) · [验证记录](../progress/m1.md#m13-cl-03--sandbox-bbox-复核--2026-12-23) · 依赖 `M1.3-CL-02`。清理 `react-css.mjs` 旧双轨选择器索引（5 张正则表），补齐 `grid-template` 简写/`max-height: none`/`overflow: visible`/`clamp` 范围/`min(<px>, <n>d?vh)` 与 `0fr` 折叠，清退剩余冗余覆写（`66 → 53`、`DSH-ADAPT 15 → 14`，设置面板改由真实 `grid-template` 命名区域渲染），并通过全量 Rust/JS/内嵌测试与 Windows Sandbox 11 用例 15 帧 BBox `0` 违例复核。

`M1.3-UI-01` · `done` · [P-0013](../proposal/0013-full-plugin-defined-ui.md) · [验证记录](../progress/m1.md#m13-ui-01-phase-1--2026-12-19) · Phase 1：共享已校验 `Archive` 与 `ReactHost` 资源/CSS/primitives/`vm.Script` 编译缓存，清理启动热点（预热 `UI_RUNTIME`、消除双次注册表扫描、移除启动期 eager 模型子进程、懒加载 `ui-chat` 额度提示），恢复统一 `ui-sidebar` 左栏树（接入 `ui-brand-official`、`ui-settings-general`、`ui-settings-account`、`ui-account-notifications`），接入 `ui-session-panel` 与 `ui-conversation` `conversation.session.header` 并删除 Rust `session_header_tabs`。

`M1.3-UI-02` · `done` · [P-0013](../proposal/0013-full-plugin-defined-ui.md) · [验证记录](../progress/m1.md#m13-ui-02-phase-2--2026-12-19) · Phase 2：补齐 `react_host.rs` 窗口级指针捕获、`Geometry` 自动测量与 `matchMedia`/resize 响应式事件，接入 `ui-layout` + `ui-responsive` 与完整右侧栏（`ui-sidebar-right`、`ui-dockkit`、`ui-sidebar-files`、`ui-sidebar-terminal`、`ui-sidebar-browser`、`ui-subagent`、`ui-deliverables`、`ui-sidebar-documentpreview`），重型画布保留为 `nativeSlot` 叶子并删除 `workspace_panel.rs`、`child_panel.rs`、`react_review.rs` 业务 UI 壳。

`M1.3-UI-03` · `done` · [P-0013](../proposal/0013-full-plugin-defined-ui.md) · [验证记录](../progress/m1.md#m13-ui-03-phase-3--2026-12-19) · Phase 3：为宿主增加 GPUI 原生虚拟列表原语，用脏版本号解耦 `Conversation::render()` 的每帧全量 JSON 同步，分离 JS 活卡片预算与 Rust 视觉缓存避免 0px 塌缩，优化 `InlineFlow` / `math_prose` 为行级排版，`code_highlights` 预计算摘要、改用 LRU 并批量 `notify()`，补齐服务使真实上游设置插件替代 `formContribution`。

`M1.2-NODE-01` · `done` · [P-0012](../proposal/0012-embedded-libnode-runtime.md) · [验证记录](../progress/m1.md#m12-node-01--2026-12-19) · 依赖 `M1.2-QJS-01`。新增内部 crate `dshr-embedded-node` 动态链接 `libnode.dll`（Node 24 ABI `137`），以共享 `dshr-node-ui` 与独立 `dshr-node-syntax` 取代 QuickJS 并彻底移除 `rquickjs` 与 10 个 polyfill/运行时文件，启用 `EnvironmentFlags` 安全加固；将产品 `dshr-plugin-host` 后端执行器、`pnpm` 包装脚本与 `bundled_distribution()`（直接识别 `dshr.exe` 同级 `resources/app.asar`）全部切换至 `dshr.exe --internal-node-worker` + 只读 `crates/plugin-host/src/asar-vfs.mjs`，彻底移除对 `DeepSeek Harness.exe` 的产品运行期与打包依赖；更新 `package-windows-preview.ps1` / `verify-windows-preview.ps1`（纳入 `libnode.dll` + `NODE-LICENSE.txt` 并禁止 `DeepSeek Harness.exe`）并新增 CI `v24.22.3` 可复现构建脚本 `tools/uc/build-libnode.ps1`；通过 `node-first` / `cef-first` 双序 CEF 共存、`installed_shared_desktop_services`（无 `DeepSeek Harness.exe`）、`verify-standalone-libnode.mjs`（`childCount=0` + `pnpm` 闭环）、`libnode-pnpm-plugin-e2e.mjs`、`runtime-boundary.test.mjs`、`code_highlights` 3/3、全套单测与桌面 `--ignored` 集成回归。

`M1.2-QJS-01` · `done` · [P-0011](../proposal/0011-layered-ui-and-quickjs-stabilization.md) · [验证记录](../progress/m1.md#m12-qjs-01--2026-12-18) · 依赖 RT-04。隔离 `syntax` 至独立进程内线程并改为 500 ms 空闲防抖 GC；修复 `react-css.mjs` 跨帧缓存失效；同主题切会话保留 `ReactComposer` / `ReactInput` 过渡帧并按 `serial` 隔离交互；为 `ReactToolCards` 增加最近会话只读视觉缓存以消除切会话卡顿与闪烁。

`M1.2-QJS-02` · `done` · [P-0011](../proposal/0011-layered-ui-and-quickjs-stabilization.md) · [验证记录](../progress/m1.md#m12-qjs-02--2026-12-19) · 依赖 `M1.2-QJS-01`。删除 P-0006 遗留的旧原生回退 UI（19 个文件 `+318 / -3,117`，净删 2,799 行，移除 `message_actions.rs`），保留在用原生壳、`rok-ui` 输入/提示/主题能力与 `child_panel.rs` 依赖，消除首帧在途先画原生再切回 React 的双轨闪烁。

`M1.2-QJS-03` · `done` · [P-0011](../proposal/0011-layered-ui-and-quickjs-stabilization.md) · [批次 A 验证记录](../progress/m1.md#m12-qjs-03-批次-a--2026-12-19) · [批次 B 验证记录](../progress/m1.md#m12-qjs-03-批次-b--2026-12-19) · [批次 C/D 与回归清零](../progress/m1.md#m12-qjs-03-批次-cd-与回归清零--2026-12-19) · 依赖 `M1.2-QJS-02`。抽取统一的 `HostedClient`（含 `ensure_started` / `ensure_started_batched`）/ `HostedSurfaceState`（托管 worker、`serial` 隔离、过渡缓冲、焦点/滚动/锚点/输入框注册表与通用帧 `Frame` / `Patch` / `Card` / `Focus` / `Scroll` / `Copy` / `External` / `Error`）和统一 `Invoke` / `Cancel` / `Reply` 服务 RPC，已完成批次 A（`react_approval` / `react_trajectory` / `react_questions`）→ B（`react_composer` / `react_input` + `react_controls` + `input_core`）→ C（`react_workspace`）→ D（`react_tool_cards`）全部 7 类专用 `react_*.rs` 桥接收敛，并修复全部 6 项既有 JS 回归。

`M1.2-QJS-04` · `superseded` · [P-0011](../proposal/0011-layered-ui-and-quickjs-stabilization.md) · 已由 [P-0012](../proposal/0012-embedded-libnode-runtime.md) / `M1.2-NODE-01` 替代（共享 `dshr-node-ui` / 独立 `dshr-node-syntax` 内嵌 `libnode.dll` 运行时取代 QuickJS）。裁剪未用 `rok-ui` features（`dropdown-menu`、`popover`、`select`）可另行评估。

`M1.2-PAR-02` · `done` · [P-0008](../proposal/0008-desktop-parity.md) · 依赖 RT-04。在 Windows Sandbox 中分批各启动一次官方参照和产品，验证空白、输入、历史、斜杠和权限五项。输出自动判定、原图、差异和进程记录，缺失证据不得通过。[测试搭建完成，五项画面未通过](../progress/m1.md#m12-par-02-windows-sandbox-五项对照)

`M1.2-PAR-01` · `done` · [P-0008](../proposal/0008-desktop-parity.md) 运行时长技术验证，依赖 M1.2 D-06.81。单次加载原包，顺序检查输入栏 CSS、侧栏、斜杠菜单和权限切换，复用隐藏 GPUI 窗口对照组件几何。以分段计时、可复验报告和已知偏差检出为完成条件。[验证记录](../progress/m1.md#m12-par-01-桌面组件快速对照)

交付可安装的桌面包，在同一 Rust Core 上完成官方 Desktop 的主要工作流，并为目标版本的随包插件提供可用入口。[M1 启动决策与待验证事项](../proposal/0005-m1-desktop-kickoff.md) · [M1 进度](../progress/m1.md)

| 任务 | 状态 | 依赖 | 产出 |
| --- | --- | --- | --- |
| `M1.1` 验证 UI 依赖与插件承载 | `in-progress` | `M0.1` 的 DSH 基线、`M0.2` 的 Core 接口 | 锁定可共同构建的 GPUI 与 rok-ui 版本。Windows 验证窗口、中文输入法和 GPU 渲染，macOS 验证构建。用同版 DSH 真实前后端插件验证 Web Client 启动、会话内 Slot、权限及卸载。确定哪些视图需要原生适配，哪些可以从 Web 兼容入口完成。 |
| `M1.2` 打通桌面主流程 | `in-progress` | `M1.1`、`M0.2` | 工作区、会话列表及跨工作区搜索、运行中切换和恢复、原包自动标题和会话分叉、消息流、发送、停止与继续生成的主按钮、候选键盘仲裁、模型重试及回合失败恢复、消息复制及从指定回复分支、回复评分、撤回与会话级 /feedback、会话目标与 `/goal` 附件、`/` 菜单、`@` 文件与会话引用、消息文本引用、草稿标签及同会话文件预览、手动压缩、计划审阅、提问和续答、会话任务清单、会话统计和 Token 用量、轮次导航和旧轮次恢复、会话标题区打开原版轨迹、会话标题栏与会话行打开工作区、正文与推理 Markdown、代码块着色、补丁及公式呈现、Markdown 图片预览、已发送消息的凭据遮盖和键盘显示、对话和文件工具路径打开原版预览、可展开的推理和含实时参数的工具树、文件变更卡、工作区变更审阅、文件交付卡、网页结果卡、终端工具卡、同会话原版子代理递归目录、活动状态及启动卡侧栏入口、审批、模型设置、原包账号和 pi-ai 模型目录及会话切换、桌面 profile 与 DSH home 的凭据环境回退和空白会话自动读取模式名册及首轮前选择。用简单的状态订阅连接 Core，并实现流式列表的合并更新与长历史渲染。[D-01，S-0001 0.249-draft](../spec/0001-runtime-and-compatibility.md#验收要求) |
| `M1.3` 接入桌面套件和插件管理 | `in-progress` | `M1.1`、`M0.3`、`M1.2` 的会话导航 | 对照[锁定版 Windows 运行清单](../progress/evidence/m1.1/windows-desktop-effective-plugins.json)验收默认与手动启用的随包插件。按有效预设验证随包 PTC 执行、程序内文件搜索、标准及 PTC 的文件交付、工作区变更记录和原包审阅、网页读取、搜索与提供方切换、PowerShell 前台调用、极简持久 shell、后台及跨回合作业、空闲完成通知与自动唤起、计划审批、提问、任务清单、子工具授权，以及子代理控制、模型发现、同树消息交付和 Agent Teams 根会话及活动直接成员的共享任务板。团队验收覆盖新建与分叉成员、领取、跨成员读取和改动权限、过期修订、等待期间的任务提交和同一根会话任务板更新。工作区审阅覆盖标准与 PTC 文件工具、Git 忽略文件及无 Git 工作区。作业面板验收实时列表、非消耗式输出观察、人工停止及会话隔离。在应用中打开覆盖原包应用名册、鉴权、目录目标、启动分发和禁用。原包消息文本引用覆盖拖选、草稿移除、提交、重开和启停。引用套件覆盖按会话目录列出文件、原包预览、历史会话和子智能体候选、快照展开、原包设置与 GPUI 的启停同步，以及草稿恢复和重启。以原版输入框重复跨工作区会话选择、目录展开和文件发送，并核对 Rust 请求身份及日志。用 GPUI 和原版输入框分别发送直接子智能体引用，核对分组和捕获水位。会话统计核对完整日志、重试计量、原包投影和精简设置。轮次导航核对完整目录、压缩后的原始消息、原包旧页跳转和回到底部。会话导出覆盖原生和兼容窗口的菜单及 `/export`，并核对同会话 Markdown、ZIP、子会话和文件附件。技能验收覆盖同预设目录、用户显式调用、标准或 PTC 模型调用、工具卡和预览。Office 验收覆盖随包运行时安装与复用、实际文件读写、标准及 PTC 的原包模型工具、输出生命周期、委托树内的文件复用与树间隔离，以及原包预览。MCP 验收覆盖原版设置、标准会话文本工具、PTC 结构化结果与超时、资源列表和读取、图片附件与重开、禁用、标准与 PTC 子代理的启动及续接、Streamable HTTP 的 JSON 与事件流，以及凭据模板轮换。自动化任务对照原包管理、GPUI 入口、关窗和切换会话后的定时投递、Rust 会话收件箱、回执、重启、固定目标、首次新建和每次新建目标，原版规则与投递记录中的跨工作区关联会话，标准和 PTC 的随包模型工具与创建卡片、通过原版控件预填 Rust 草稿，归档时确认并停止该会话的活动任务，以及原版手动创建、编辑冲突、暂停恢复、删除和重复规则的运行记录。按适用的操作验证安装、启用、禁用、错误提示、更新和恢复。对存在 React/DOM 依赖的入口，沿用 M1.1 证实的受限 Web 承载或完成专用适配。[D-02，S-0001 0.249-draft](../spec/0001-runtime-and-compatibility.md#验收要求) |
| `M1.4` 验收与打包 | `in-progress` | 并行验证安装，最终验收依赖 `M1.2`、`M1.3` | 构建每用户 Windows x64 MSI，验证安装、升级、卸载及数据保留。复验新机器首次启动、重启和数据恢复。记录官方流程对照结果和桌面性能基准，冻结用于 M2 的插件迁移清单。[D-03，S-0001 0.249-draft](../spec/0001-runtime-and-compatibility.md#验收要求) |

规定平台上须通过 D-03 的安装验证，并可从安装包完成 D-01 的每条流程。该平台上的随包插件在 GPUI 或指定的 Web 兼容入口通过 D-02 后，方可完成 M1。会话内扩展连同其交互一起验收。若上游组件只能挂载在完整 Web Client，需用其实际工作流验证入口可达和会话状态一致，再确认是否满足对齐要求。随包插件确有平台或运行条件限制时，矩阵记录上游条件和取舍，影响验收范围的变更经规格评审确认。[桌面验收要求](../spec/0001-runtime-and-compatibility.md#验收要求)

`M1.2` 的 Windows 同窗侧栏原型按 S-0001 0.255-draft 验证原版文件树、预览和手动终端。先使用 Kurogane 和锁定版 DSH 的隔离会话核对 A→B→A 时的浏览器、页面、Shell PID、切换前和离开期间的输出、重新输入及会话隔离。采样切换稳定后的进程树内存，检查标签和应用退出时的进程清理。通过后接入 Rust 会话。[运行时规格](../spec/0001-runtime-and-compatibility.md#m1-desktop-插件验证)

`M1.3` 按 S-0001 0.256-draft 接通管理页与同窗右栏的 Desktop profile。用原包页面修改启停和配置，核对右栏实时生效及重启恢复，并在实际 Rust 会话回归 A→B→A 的浏览器、页面、Shell PID 和输出。[运行时规格](../spec/0001-runtime-and-compatibility.md#m1-desktop-插件验证)

`M1.4` 按 S-0001 0.258-draft 验证统一 `dshr.exe`。复跑 Release 的无 CEF Headless 和旧文件 profile，从旧 MSI 升级后实测开始菜单与无参数启动。检查 CEF 在首次打开管理页或右栏时加载，并复验原版 Shell 接续。[启动决策](../proposal/0005-m1-desktop-kickoff.md) · [验收规格](../spec/0001-runtime-and-compatibility.md#验收要求)

`M1.3`、`M1.4` 按 S-0001 0.259-draft 将余下的独立插件窗口迁入已有 Kurogane 页面，迁移 Rust 会话桥接和自动化后移除 WebView2。使用锁定版 DSH `0.2.2-rc.5` 和 Release MSI 逐入口验证浏览器、Shell 接续、定时投递、配置恢复和内存。[同窗承载](../spec/0001-runtime-and-compatibility.md#m1-desktop-插件验证)

`M1.2` · `in-progress` · 按 S-0001 0.354-draft 调整主界面、重命名和归档确认，并接通同窗通用、模型、内置插件与 Agent 预设。补齐合并式模型选择、输入区统计详情和上下文占用。依赖 `M1.3` 现有 Desktop profile 和 Kurogane 承载。以 Cargo 默认路径 `target/debug/dshr.exe` 运行 Windows 桌面验收，覆盖空白 profile 首次打开、四个设置分类的 DSH 原版浅色和深色样式及原版交互。用真实模型复验首轮提交反馈、流式正文、内部提示隐藏和工作区会话树和连续思考与工具调用的过程组。[D-04](../spec/0001-runtime-and-compatibility.md#d-04-桌面基础界面对齐)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06 至 D-06.6，S-0001 0.275-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 在 GPUI 主窗口承载原包 React。审批、命令、引用、模型、权限、计划审阅、提问、目标栏、附件栏、会话任务清单、待发送队列和消息区工具调用与结果卡片共用宿主。验收同会话决定、续答草稿、计时、同窗图片预览、系统拖放、附件横向滚动、任务状态更新、队列编辑写入、工具状态更新、结果详情展开和无 CEF 渲染。保留 [D-05 原生适配试验](../spec/0001-runtime-and-compatibility.md#d-05-内置桌面-client-的原生承载) 的记录。

`M1.2`、`M1.3` · `in-progress` · 接续 [D-06.7 与 D-06.8，S-0001 0.277-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 验证主窗口中的交付卡、`present` 结果、计划模式按钮和 Agent 模式选择及标签。计划继续覆盖输入框与引用标签、侧栏与工作区、消息正文和操作、统计、独立文件动作及评价。既有 Kurogane 入口沿用当前承载。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.9，S-0001 0.278-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，先在消息列表验收用户正文的引用、引文、凭据遮盖和历史恢复，再接续回复正文与消息操作。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.10，S-0001 0.279-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包回复正文、推理区域及 Markdown 链接，接续工作过程与消息操作。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.11，S-0001 0.280-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验证已发消息的附件、图片预览和历史恢复，以及回复复制、分支和评分入口。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.12，S-0001 0.281-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包会话活动与 Token 用量、已结束回复的单轮计量、详情和精简模式。输入框本体接入时验收原包上下文占用。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.13，S-0001 0.282-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，在主窗口验收原包整轮工作过程、跨步成员、保留回复和历史恢复。逐步骤分组及轮次导航继续接入。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.14，S-0001 0.283-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收主窗口的原包轮次标记、长列表滚动、问答预览、回合定位和运行中标记。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.15，S-0001 0.284-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包输入栏布局、原生草稿交接、同窗指令和附件入口、发送以及上下文占用详情。草稿引用与引文装饰继续接入。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.16，S-0001 0.285-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包草稿引用标签，把文件、目录和会话引用接到现有 GPUI 文本范围和 Rust 提交接口。引文交互继续接入。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.17，S-0001 0.286-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包逐步工作过程的状态、分组、同组工具详情、显示模式和整轮折叠。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.18，S-0001 0.353-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包左栏的工作区树、会话操作、归档筛选、跨工作区正文搜索和导航恢复。选中项维持选中底色，鼠标操作与键盘焦点分别验证。[Windows 开发版验收记录](../progress/m1.md#m12m13--原版工作区和会话左栏)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.19，S-0001 0.288-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收标题栏与左栏会话菜单的原版应用选择、启动目标及重启恢复。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.20，S-0001 0.289-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收交付卡应用选择、显示文件位置、文件预览及会话作用域。接续工具和正文链接的文件操作。[Windows 开发版验收记录](../progress/m1.md#m12m13--原版交付卡文件操作)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.21，S-0001 0.290-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收工具卡、交付文件和正文文件链接的原包右键菜单，以及文件定位、复制路径和另存为。[接入与验证记录](../progress/m1.md#m12m13--原版消息区文件右键菜单)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.22，S-0001 0.291-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收消息区图片与同窗大图的原包右键菜单、工作区图片复制、系统剪贴板、原始文件保存和取消。[接入与验证记录](../progress/m1.md#m12m13--原版消息区图片右键菜单)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.23，S-0001 0.292-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收同一消息内跨段拖选、引用按钮、原包草稿装饰、移除、发送与会话隔离。[接入与验证记录](../progress/m1.md#m12m13--原版消息选段与草稿引文)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.24，S-0001 0.294-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收文本浮窗的行号、分页、刷新和会话隔离，以及图片浮窗的适应宽度、缩放、平移与图片操作。PDF 和 Office 继续使用现有 CEF 侧边栏，从原包文件菜单验证入口和正文。[文本记录](../progress/m1.md#m12m13--原版文件浮窗与行号定位) · [图片和文档记录](../progress/m1.md#m12m13--原版图片浮窗与-cef-文档预览)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.25，S-0001 0.295-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包图片系统拖放、Windows Shell 复制、取消、暂存清理和放大后的原包平移。[接入与验证记录](../progress/m1.md#m12m13--原版图片拖出)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.26，S-0001 0.296-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收 GPUI 左栏的工作区及会话拖放排序、取消、折叠长列表和重启恢复。[接入与验证记录](../progress/m1.md#m12m13--原版左栏拖动排序)

`M1.2`、`M1.3` · `done` · 按 [D-06.27，S-0001 0.297-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收原包文件浮窗的移动、缩放、视口约束和正文操作。[接入与验证记录](../progress/m1.md#m12m13--原版文件浮窗移动和缩放)

`M1.2`、`M1.3` · `done` · 按 [D-06.28，S-0001 0.298-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收回复评价及会话反馈表单、中文分类和详情、持久化、撤回与会话隔离。[接入与验证记录](../progress/m1.md#m12m13--原版反馈表单直渲)

`M1.2`、`M1.3` · `done` · 按 [D-06.29，S-0001 0.299-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收 GPUI 原包会话改名、活动归档确认、取消与持久化。[接入与验证记录](../progress/m1.md#m12m13--原版会话改名和归档确认)

`M1.2`、`M1.3` · `done` · 按 [D-06.30，S-0001 0.300-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，验收 GPUI 原包归档结果提示、撤销、筛选及自动消失。[接入与验证记录](../progress/m1.md#m12m13--原版归档提示与撤销)

`M1.2`、`M1.3` · `in-progress` · [D-06.31，S-0001 0.353-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 记录原包轨迹的 GPUI 直渲试验，窗口回归覆盖打开、Esc 返回、复开和加载时点击返回。M1 可通过现有 CEF 入口验收轨迹，与 PDF、Office 预览采用同一口径。[轨迹接入记录](../progress/m1.md#m12m13--原版会话轨迹直渲)

`M1.2` · `done` · 运行中切换会话的 Windows 开发版回归。验证 A→B→A 的审阅、提问、队列、后台结算、停止与失败后继续生成。安装版复验随 `M1.4` 进行。[实机记录](../progress/m1.md#m12--运行中会话切换实机回归)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.32，S-0001 0.302-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，将模型重试及回合失败接入消息区的原包聊天 Slot，验收重试计时与结算、详情展开和失败后继续生成。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.33，S-0001 0.303-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，接入消息区原包后台作业通知。验收原包对唤起和普通通知的显示、展开与历史恢复。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.34，S-0001 0.304-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，接入原包工作区改动卡片及悬停差异预览，复验从卡片打开侧栏指定文件。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.35，S-0001 0.305-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，将输入区的工作区按钮、菜单和目录选择流程接入通用宿主，并复用现有会话导航和目录选择接口。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.36，S-0001 0.306-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，将左栏的新会话、插件和自动化任务入口接入通用宿主，并验证面板选中态。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.37，S-0001 0.307-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，将空白会话欢迎区接到已挂载原版工作区选择器的宿主，验证空白和有历史会话切换。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.38，S-0001 0.308-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，将标题区原包子智能体目录接入通用宿主，并复用会话投影和子会话打开接口。

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.39，S-0001 0.309-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)，将原包后台作业列表接入标题栏，验证输出订阅、停止和切换隔离。

`M1.2`、`M1.3` · `done` · [D-06.40，S-0001 0.310-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入标题区自动化任务目录和左栏会话标记。Worker 与 Host 专项覆盖任务归属、刷新、单项和删除回执。Windows 前台验证多项菜单及键鼠焦点。[实现记录](../progress/m1.md#m12m13--原版自动化任务入口) · [前台复验](../progress/m1.md#m12m13--标题栏原包菜单宿主复验)

`M1.2`、`M1.3` · `done` · [D-06.4，S-0001 0.317-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 收拢标题栏弹层适配、请求回执、选择切换清理和 Worker 测试夹具。用 D-06.38 至 D-06.40 验收焦点、业务回执及跨会话隔离。[验证记录](../progress/m1.md#m12m13--标题栏原包菜单宿主复验)

`M1.2`、`M1.3` · `done` · [D-06.41，S-0001 0.320-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入消息区自动化任务创建卡片与左栏会话悬停详情。实时结算、历史重开、目录更新和会话隔离通过回归，Windows 前台验证长任务名折行及创建卡片打开对应任务。[验证记录](../progress/m1.md#m12m13--原包任务卡点击和设置入口焦点复验) · [悬停布局自动化回归](../progress/m1.md#m12--左栏任务悬停窗口回归)

`M1.2`、`M1.3` · `in-progress` · [D-06.42，S-0001 0.312-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 已接入原版欢迎区鱼形悬停动效。原包关键帧和动画偏好传递通过回归。Windows 前台复验悬停、移出和进入历史会话后的卸载，关闭系统动画后的前台行为待复验。[验证记录](../progress/m1.md#m12m13--欢迎区鱼形动效与预设弹层前台复验)

`M1.2`、`M1.3` · `done` · 按 [D-06.43，S-0001 0.313-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入欢迎区原包 Canvas。前台验证空白点击、两种效果和结束清空，锁定版专项验证减少动态效果、工作区刷新和离开会话后卸载。[验证记录](../progress/m1.md#m12m13--原版欢迎区像素鲸)

`M1.2`、`M1.3` · `done` · 按 [D-06.44，S-0001 0.314-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入标题栏的原包右侧栏入口。锁定包通过状态、鼠标、键盘和切换隔离回归，Windows 前台通过打开、隐藏入口、收起及恢复入口。[验证记录](../progress/m1.md#m12m13--原版标题栏右侧栏入口)

`M1.2`、`M1.3` · `done` · 按 [D-06.45，S-0001 0.315-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入会话标题栏的原包更多操作。锁定包通过焦点、菜单状态和动作归属回归。Windows 前台验证 Markdown 复制、键盘打开和关闭，以及保存并读回当前会话的日志 ZIP。[验证记录](../progress/m1.md#m12m13--原版会话标题栏更多操作)

`M1.2`、`M1.3` · `done` · 按 [D-06.46，S-0001 0.320-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入左栏底部的原包设置入口。Worker 验证按键和禁用状态，Windows 验证鼠标打开、关闭后焦点返回及 Enter 和空格重新打开。[验证记录](../progress/m1.md#m12m13--原包任务卡点击和设置入口焦点复验)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.47，S-0001 0.318-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入 GPUI 消息区的原包工作流运行卡片。事件顺序、历史读回、展开和会话隔离通过自动化回归，前台已验证已完成及已取消成员的布局与展开。实机验证运行中打开成员需要 Desktop 暴露工作流工具并在成员仍存活时发布运行事件与子会话观察信息。[运行中验证缺口](../progress/m1.md#m12m13--原包工作流运行中复验条件)

`M1.2`、`M1.3` · `done` · 按 [D-06.48，S-0001 0.319-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入 GPUI 主窗口的原包会话标题。Windows 前台通过长标题裁切、三种改名入口、保存后更新及切换恢复，锁定版 Worker 通过过期事件隔离。[验证记录](../progress/m1.md#m12m13--原包会话标题直渲)

`M1.2`、`M1.3` · `done` · 按 [D-06.49，S-0001 0.320-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入消息区的原包已提交计划及文档预览。标准工具和 PTC 记录均通过回放验收，Windows 前台通过打开后定位、多个计划切换、键盘关闭和会话隔离。[验证记录](../progress/m1.md#m12m13--原包已提交计划直渲)

`M1.2`、`M1.3` · `done` · 按 [D-06.50，S-0001 0.321-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包团队协作开关和停用确认。Windows 验证键鼠操作、焦点恢复、持久化与会话隔离，锁定版 Worker 验证写入失败和重试。[验证记录](../progress/m1.md#m12m13--原包团队协作开关直渲)

`M1.2`、`M1.3` · `done` · 按 [D-06.51，S-0001 0.322-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入左栏原包展开、折叠与折叠态新建会话入口。锁定版 Worker 和 Windows 前台验证按钮、快捷键、窗宽转换、焦点和搜索生命周期。[验证记录](../progress/m1.md#m12m13--原包左栏展开与折叠)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.52，S-0001 0.323-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包通用命令结果、团队错误和手动压缩卡片。后台验证通过历史与实时结算的归属、单行摘要及展开。前台已验证团队与压缩失败，修正后的单行排版与成功压缩的展开待前台复验。[验证记录](../progress/m1.md#m12m13--原包命令结果与手动压缩)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.53，S-0001 0.324-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包技能调用卡，验证标准、PTC、说明展开和会话隔离。[验证记录](../progress/m1.md#m12m13--原包技能调用卡直渲)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.54，S-0001 0.325-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包斜杠技能候选和消息技能引用，复用会话目录、草稿回写和 GPUI 浮动预览。[验证记录](../progress/m1.md#m12m13--原包技能补全与消息引用)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.55，S-0001 0.326-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 把原包额度提醒接入 GPUI 工作区根，验证实时错误、后台回合、会话切换及历史恢复。[验证记录](../progress/m1.md#m12m13--原包全窗额度提醒)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.56，S-0001 0.327-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包左侧栏「更多」，验证任务入口固定、插件浏览、Creator 草稿及键盘和会话切换。[验证记录](../progress/m1.md#m12m13--原包左侧栏更多)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.57，S-0001 0.328-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包实时运行状态，核对计时、来回切换、停止结算、减少动画及消息滚动。[验证记录](../progress/m1.md#m12m13--原包聊天运行状态)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.58，S-0001 0.329-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包「回到底部」，核对键鼠、虚拟列表尾部跟随和会话隔离。[验证记录](../progress/m1.md#m12m13--原包回到底部)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.59，S-0001 0.330-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包新回合待提交回显，验证文本、实际暂存附件、提交回执、失败恢复和切换隔离。[验证记录](../progress/m1.md#m12m13--原包新回合待提交回显)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.60，S-0001 0.331-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包插入消息回显，验证收件箱确认、改投待发送队列、正式消息接替和切换隔离。[验证记录](../progress/m1.md#m12m13--原包插入消息回显)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.61，S-0001 0.332-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包聊天代码块，验证语言分派、嵌套定位、复制、换行和流式公式结算。[验证记录](../progress/m1.md#m12m13--原包聊天代码块)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.62，S-0001 0.333-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包目标命令回显，验证命令标签、正文遮盖、结果顺序、切换隔离与重开恢复。[验证记录](../progress/m1.md#m12m13--原包目标命令回显)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.63，S-0001 0.334-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包 Cordis 专用工具卡，验证源码、结果序号、Host 清单刷新与会话隔离。[验证记录](../progress/m1.md#m12m13--原包-cordis-工具卡)

`M1.2` · `in-progress` · 按 [D-06.64，S-0001 0.335-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包 Cordis 左侧栏管理面板，验证跨会话分组、版本选择、Host 操作回执和关闭后的焦点恢复。动态 Client 运行和业务视图仍待接入。[验证记录](../progress/m1.md#m12--原包-cordis-管理面板)

`M1.2` · 按 [D-06.64，S-0001 0.336-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 补真实非空 Shared Host 的生命周期回归，覆盖首次操作的会话绑定、会话切换后的归属校验和真实审批回执。[验证记录](../progress/m1.md#m12--原包-cordis-共享-host-生命周期)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.65，S-0001 0.337-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 将当前会话的 Cordis Client 启动接入原包 Runner 和消息区业务插槽。验收覆盖真实 Host 取源码与结算、原包运行卡点击、过期运行、停止和会话切换。模型批准、Client Host 调用和窗口验收待补。[验证记录](../progress/m1.md#m12--原包-cordis-client-运行卡)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.66，S-0001 0.338-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入原包的版本批准、已授权版本恢复和业务卡 Host 调用。覆盖真实 Host 批准、后续版本装载、身份不匹配、迟到回执和侧栏关闭时的消息区请求。更多注入服务和实际窗口验收待补。[验证记录](../progress/m1.md#m12--cordis-批准与-host-调用)

`M1.2`、`M1.3` · `in-progress` · 按 [D-06.67，S-0001 0.339-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 为 Cordis 业务控件装配原版定时器和主题服务，验证配色、令牌覆盖替换、定时与卸载清理。配色切换中的运行连续性及窗口验收待补。[验证记录](../progress/m1.md#m12--cordis-定时器与主题服务)

`M1.2` · `in-progress` · 按 [D-06.68，S-0001 0.340-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 让消息区配色更新保留运行中的 Cordis Client、控件状态和在途请求。覆盖深浅往返、回执结算与真实会话切换清理，实际窗口外观仍随集中桌面验收。[验证记录](../progress/m1.md#m12--cordis-配色切换)

`M1.2` · `in-progress` · 按 [D-06.69，S-0001 0.341-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接通原版 Cordis 运行卡的业务插槽声明，覆盖普通回调、生成器、迟到注册、同键替换、释放恢复、卡片重开和会话归属。实际窗口外观随集中桌面验收。[验证记录](../progress/m1.md#m12--cordis-业务插槽注册)

`M1.2` · `in-progress` · 按 [D-06.70，S-0001 0.342-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 为 Cordis 业务插槽接入当前会话的运行与待处理交互状态，验证实时更新、控件与请求的连续性、切换初始化和旧代次隔离。实际窗口外观随集中桌面验收。[验证记录](../progress/m1.md#m12--cordis-业务控件会话状态)

`M1.2` · `in-progress` · 按 [D-06.71，S-0001 0.343-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接入 Cordis 业务控件的 `useSession`，验证完整历史的会话绑定、提交后首轮等待、持久 `turn/start` 接替、与 `useSessionStatus` 的一致性及切换清理。实际窗口外观随集中桌面验收。[验证记录](../progress/m1.md#m12--cordis-业务控件会话快照)

`M1.2` · `in-progress` · 按 [D-06.72，S-0001 0.344-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 为 Cordis 业务控件接入锁定 Host 的会话投影读取与订阅，覆盖原包首帧、实时变化、序号衔接及会话释放。实际窗口外观随集中桌面验收。[验证记录](../progress/m1.md#m12--cordis-业务控件会话投影)

`M1.2` · `done` · 按 [D-06.1 与 D-06.2，S-0001 0.344-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 补充隐藏 Windows GPUI 窗口的原版输入菜单布局回归。浅色和深色各核对命令与引用候选行、模型与权限的触发器及弹层选项。复用通用宿主的几何事件，并验证原版弹层收到 Esc 后关闭。[验证记录](../progress/m1.md#m12--原版输入菜单后台布局回归)

`M1.2` · `done` · 按 [D-06.73，S-0001 0.345-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 统一输入选择器的弹层锚点，并在隐藏 Windows GPUI 窗口核对模型及权限的常规对齐、边缘定位和 Esc 焦点恢复。[验证记录](../progress/m1.md#m12--原版输入选择器定位与焦点)

`M1.2` · `done` · 按 [D-06.5 与 D-06.6，S-0001 0.345-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 增加两个运行中会话的隐藏主窗口联合回归。使用同名调用 ID 和队列条目 ID 验证 A→B→A 的隔离、后台更新及详情展开。[验证记录](../progress/m1.md#m12--运行中切换的任务队列和工具卡)

`M1.2` · `done` · 按 [D-06.74，S-0001 0.346-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 将 Cordis 原版主题服务接到既有应用设置。锁定 Host 验证写入与拒绝，隐藏 GPUI 主窗口验证在途请求期间修改字号、实际正文重排及运行卡响应。[写入验证](../progress/m1.md#m12--cordis-原版主题设置写入) · [主窗口验证](../progress/m1.md#m12--cordis-主题设置主窗口验收)

`M1.2` · `done` · 按 [D-06.75，S-0001 0.347-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 统一标题栏原包目录的焦点滚动。在隐藏 GPUI 主窗口验证三个弹层的锚点、原生滚轮及 Escape 焦点归还，并核对子智能体目录的 Home 与 End 将所选行滚入视口。[验证记录](../progress/m1.md#m12--标题栏目录的焦点与滚动)

`M1.2` · `done` · 按 [D-06.46 与 D-06.76，S-0001 0.352-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 将原包快捷键速查限定为只读查阅，移除左栏独立速查和导入按钮。原包 Worker 和隐藏主窗口回归覆盖既存绑定、设置入口、头像尺寸和焦点归还。[验收记录](../progress/m1.md#m12--左栏底部与只读快捷键速查)

`M1.2` · `done` · P0 按 [D-06.78，S-0001 0.355-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 统一原包布局、主题、悬停和事件分派。以原包浏览器和直渲自动对照、隐藏主窗口交互回归验收，逐步删除业务层覆盖。[首批验证](../progress/m1.md#m12--通用宿主与原版自动对照) [P0 收尾验证](../progress/m1.md#m12--p0-通用-css-与多尺寸回归)

`M1.2` · `done` · [D-06.79，S-0001 0.356-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 扩大原包对照，验证 `/`、`@`、权限菜单、左栏、技能卡和作业弹层，删除重复布局覆盖。[分区验证](../progress/m1.md#m12--输入菜单左栏消息卡和弹层对照)

`M1.2` · `done` · [D-06.80，S-0001 0.357-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 增加设置、插件管理与会话列表原包对照，清理重复样式和接线。[设置、插件管理与会话列表对照](../progress/m1.md#m12--设置插件管理与会话列表对照)

`M1.2` · `done` · [D-06.81，S-0001 0.358-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) P0-1 补齐公共 CSS，P0-2 清理三处专用适配，P0-3 统一弹层事件与生命周期，P0-4 增补原包对照，P0-5 多尺寸和全量回归。 [P0 收尾验证](../progress/m1.md#m12--p0-通用-css-与多尺寸回归)

`M1.2` · `done` · [D-06.82，S-0001 0.359-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) P1 首批统一原包注册、服务查找、事件和清理。以输入栏、提问、反馈、后台作业为首批接入与回归范围。 [P1 注册与回归](../progress/m1.md#m12--p1-插件注册与-slot-回归)

`M1.2` · `done` · [D-06.83，S-0001 0.360-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) P1 统一 Slot、服务注入与动态插件注册，清理已接插件专用渲染适配。 [P1 注册与回归](../progress/m1.md#m12--p1-插件注册与-slot-回归)。 [P1 收尾验证](../progress/m1.md#m12--p1-通用分区与行显隐)

`M1.2` · `done` · [D-06.84，S-0001 0.361-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) P1 收尾，移除左栏分区、工作区行显隐和自动化任务排版的专用渲染分支。 [P1 收尾验证](../progress/m1.md#m12--p1-通用分区与行显隐)

`M1.2` · `done` · 按 [D-06.77，S-0001 0.351-draft](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui) 接通 Cordis 业务单行和多行输入。隐藏主窗口验证字段布局、编辑回执、会话释放和 GPUI 组合文本接口。系统输入法候选窗随 D-01 桌面交互验收。[窗口验证](../progress/m1.md#m12--cordis-业务文本框窗口验收) · [组合输入](../progress/m1.md#m12--cordis-文本框组合输入)

## M2 原生模块规范与大部分插件迁移

交付原生模块规范 v1、Rust SDK、参考实现以及完成迁移和性能验收的插件清单。后端用 Rust，含界面的模块用 rok-ui。

| 任务 | 依赖 | 产出 |
| --- | --- | --- |
| `M2.1` 稳定模块规范和 SDK | `M0.4`、`M1.1`、`M1.4` | 定义模块 ID、版本和宿主兼容范围、依赖、设置 schema、权限、生命周期、服务或工具注册、UI 扩展点、事件、错误、线程与状态约束。定义独立 Rust 后端的包格式、平台标识、协议协商和升级规则。 |
| `M2.2` 完成两个参考模块 | `M2.1` 草案 | 实现一个可独立发布的后端模块，以及一个含 rok-ui 面板的前后端模块。走通安装或构建、配置、启用、取消、卸载、升级、错误恢复及宿主版本不兼容。根据实测修订并发布 v1。 |
| `M2.3` 分批迁移默认插件 | `M2.2` | 先迁移高频、边界清晰的 Host 能力，再迁移设置、工具卡片和侧栏面板等 UI 扩展。每批补齐上游对照、配置与历史兼容验证、启用默认实现和回退记录。 |
| `M2.4` 性能与发布验收 | `M2.3` | 发布插件迁移矩阵、数据升级和回退说明，以及原生默认路径和 DSH 混合运行路径的基准结果。 |

参考模块通过 SDK 和发布流程后，按 M1 冻结的默认业务插件清单验收迁移。以用户可识别的能力为计数单位，合并同一能力的 Host 与 Client，排除纯加载和装配条目。超过 50% 的能力完成原生迁移，带界面的能力中也有超过 50% 完成 Rust 后端与 rok-ui 视图的迁移。计入的能力通过行为、数据回归和回退测试。外部模块作者能按 SDK 文档复现版本兼容、升级与弃用流程。

## 性能验收口径

M0 记录插件激活和工具调度开销。M1 建立官方 Desktop 与项目混合插件模式的桌面基准。M2 同时测原生默认模式和兼容模式，使用相同平台、数据集、插件能力及发布构建。通过脚本化模型控制输出节奏，排除网络波动对 UI 测量的影响。每个场景重复采样，记录样本数、操作系统、硬件和构建版本。

桌面指标包括冷启动到可交互时间、进程树空闲内存、长会话流式渲染 P95 帧耗时，以及工具从调度到收到结果的额外开销。混合模式将 Node 和 Web 子进程计入总量。暂定 M2 原生路径的冷启动 P95 或空闲内存至少一项较同功能的官方版降低 20%，其余主要指标的回归上限为 10%。M1 取得基线后复核阈值并记录验收口径。

## 第一周交付物

1. 固定 DSH 版本与首批验收名单，保存 Base 实际加载图，标出每个必需插件的依赖和执行入口。
2. 用临时测试 profile 跑一条纵向用例。Rust 发起请求，原版 Cordis 插件注册能力并提供结果，卸载时释放注册。增加一条会话事件与同步 hook 探针，明确哪些语义要保留在 Node 内。
3. 把探针结果写回规格和兼容矩阵，确认 M0 首批替换项，然后启动 Rust Core 最小会话用例。
