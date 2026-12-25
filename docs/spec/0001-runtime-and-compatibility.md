# 运行时与 DSH 兼容规格草案

`S-0001` · `0.376-draft` · `draft`

适用于 M0 的 Rust Core 与 DSH 后端兼容，以及 M1 的桌面兼容。M2 将另立原生模块规格，沿用本文件中已经验证的能力与回归用例。[框架提案](../proposal/0001-framework-direction.md) · [M0 性能优先提案](../proposal/0004-m0-performance-first.md) · [里程碑计划](../plan/roadmap.md)

## D-07 桌面运行时边界

- **D-07.1b** 已有会话的原生草稿附件按数据目录、工作区和会话隔离。异常退出后重开原会话，按选择顺序恢复已完成暂存且可校验的引用，不自动发送。未完成、缺失或损坏的附件须提示用户重新添加。移除或移交发送后清除对应草稿引用。验证异常终止、重开、跨会话隔离和移除。上游 0.3 的页面卸载标记只告知附件不可用，原生恢复由 Rust 管理，JS 装饰层不另存副本。

2026-12-12 · [P-0009](../proposal/0009-desktop-runtime-ownership.md) · [M1-RT](../plan/roadmap.md#m1-rt-桌面运行时收敛)。本节优先于 D-01 至 D-06 和既有兼容矩阵中冲突的进程、连接与回退安排。原有用户行为、兼容性和权限要求继续适用。

- **D-07.1** 普通冷启动、恢复本地历史和内置模型与权限菜单只有一个 `dshr.exe`。全应用唯一 Rust Core 对会话、授权、回合、工具调度及持久化负责。界面通过 Core 命令和事件获取状态，禁止创建另一套 Agent、会话副本或写入者。产品任何路径均不得启动、连接或内嵌完整官方 Desktop Host 及其监督程序。
- **D-07.1a** Windows 桌面按数据目录持有唯一主实例。再次双击或使用 desktop profile 启动同一目录时，在创建 GPUI 和 Core 前识别已有实例，恢复最小化的主窗口并请求前台，随后退出重复入口。不得打开第二个写入者或覆盖草稿。不同目录可隔离运行。实例退出或崩溃后释放所有权，不依赖删除残留文件。验证同目录并发启动、重复启动、草稿保留、独立目录、正常及异常退出后重开。重启入口进程须单列，不计作首个实例派生的进程。
- **D-07.2** 内置 React 由 Rust 在进程内通过 `dshr-embedded-node`（动态链接 `libnode.dll`，Node 24 LTS ABI `137`）在专用 JS 线程统一驱动：共享 `dshr-node-ui` 线程承载全部内置 React Client 与隔离 `node:vm` Cordis Client Compartment，独立 `dshr-node-syntax` 线程承载代码高亮与 diff 投影。UI 运行时须强制启用 `kNoCreateInspector`、`kNoStartDebugSignalHandler`、`kNoNativeAddons`、`kNoGlobalSearchPaths` 与 `kHideConsoleWindows`，不再依赖 `rquickjs` 或 QuickJS polyfill 运行时。多个窗口和组件共享同一运行时，各自拥有独立实例和生命周期，通过内存通道提交更新及回送事件。切换或释放后丢弃迟到帧与回调。运行时错误须可见，失败时不得扩大授权或回退到任何独立 React 进程。
- **D-07.2a** 内嵌 `libnode` 运行时的验证须覆盖：静态边界与 `EnvironmentFlags` 加固及零 `rquickjs` 依赖检查（`crates/desktop/compat/runtime-boundary.test.mjs`）、`dshr-embedded-node` 单元测试（JS/Wasm 陷阱/`node:crypto`/`node:vm`/定时器与消息往返）、无 CEF 运行时下的独立目录启动与 `pnpm` 闭环验证（`tools/uc/verify-standalone-libnode.mjs`），以及针对内嵌 `libnode` 夹具的 6 套 React 交互回归（`crates/desktop/compat/check-embedded-react.mjs`）。
- **D-07.3** 允许外部工具、尚未迁移的后端 JS 插件、第三方插件及随包 `pnpm` 依赖管理按实际请求隔离运行，记录触发者和释放条件。产品后端 `dshr-plugin-host`（`executor.rs` / `desktop_shared.rs`）与 `pnpm` 运行时统一复用同一 `libnode.dll` 的内部隐藏入口（`dshr.exe --internal-node-worker --expose-internals`）配合产品级只读 `app.asar` VFS（[asar-vfs.mjs](../../crates/plugin-host/src/asar-vfs.mjs)）与 RAII `node.cmd`/`node` 包装脚本；发行包发现支持直接读取 `dshr.exe` 同级 `resources/app.asar`（无需 `DeepSeek Harness.exe`）。以 `installed_shared_desktop_services`（无 `DeepSeek Harness.exe` 的 `app.asar` 目录）、[libnode-pnpm-plugin-e2e.mjs](../../tools/uc/libnode-pnpm-plugin-e2e.mjs)、[verify-standalone-libnode.mjs](../../tools/uc/verify-standalone-libnode.mjs)（独立目录冷启动 `childCount=0` 与插件安装/调用/卸载闭环）及 Windows 打包校验（[package-windows-preview.ps1](../../tools/m1.4/package-windows-preview.ps1) / [verify-windows-preview.ps1](../../tools/m1.4/verify-windows-preview.ps1) 纳入 `libnode.dll` + `NODE-LICENSE.txt` 并禁止 `DeepSeek Harness.exe`）验收。不得用上述进程托管内置 React UI 或完整 DSH 后端。上游对照程序只能由独立测试启动。
- **D-07.3a** 产品构建不包含旧宿主的启动、附加、会话镜像或兼容窗口入口，也不再随包分发 CEF 运行时（[P-0015](../proposal/0015-webview2-and-dist-trimming.md)）。允许读取发行包的 profile 和预设元数据，不得启动内置 Web App。工作区侧栏由 GPUI 渲染，手动终端经 Core 校验工作区、会话和用户操作后调用原包控制器。外部浏览仅在用户显式打开右侧栏外部网页时按需调用系统 Microsoft Edge WebView2 运行时（静态链接 `WebView2LoaderStatic.lib`），只接受 HTTP(S) 无凭据地址，拒绝弹窗、非 HTTP(S) 导航和浏览器权限请求，不提供任何宿主命令桥；目标机器缺失 WebView2 运行时时在侧栏显示中文提示且不影响主程序启动。切换会话后旧面板不得操作新会话的终端。
- **D-07.3b** 服务实现、可导入的服务和最后一次卸载由 Rust 根决定。JS 只在获得的作用域内调用原包及其子插件。连接故障时原代请求失败，恢复须先回收旧进程，禁止将旧句柄转发给新实例或自动重放写操作。已就绪的活动定时订阅可从持久化记录重建一次。配置错误、未获授权或重复失败应报告给用户。用存活的另一消费者、强制退出、代码替换、重选和卸载验证。
- **D-07.3c** 已持久化的定时提醒唤醒桌面会话时，若内置 DeepSeek 模型未配置密钥，Core 仍在原会话消费该提醒并以模型错误结束回合。缺少密钥时不发送模型请求。重启不得再次投递或消费该提醒。普通发送、CLI 和其他配置错误保留既有前置检查。用锁定版日志读取器核对消息 ID、尝试次数、回合结束原因及重启前后状态。
- **D-07.3d** 内置 DeepSeek Messages 解码器检出的响应格式错误以 `MALFORMED_RESPONSE` 结束回合。工具起始块缺少对象类型的 input 时禁止派发调用。不得覆盖提供方错误、断流、取消或本地事件接收错误。验证真实流式响应、错误回执、工具派发次数和重开结果。
- **D-07.3e** 等待沙箱升级审批时中止整个回合，Core 只结算一次审批和工具结果，回执错误为 `AbortError` / `ABORTED`，回合以 `aborted` 结束。仅取消审批且回合未中止时保留 `SANDBOX_ESCALATION_CANCELLED`。两种情况均不得执行待批操作。用临时文件和重开后的会话日志验证。
- **D-07.3f** 桌面 read_image 对已授权文件沿用 R-26。自动后端无法直接接纳时，允许使用已绑定的锁定桌面附件运行时处理已读字节。提供方明确报告请求超过可用上下文大小时按 CONTEXT_WINDOW_EXCEEDED 处理，沿用现有压缩策略，不得重放已完成的工具调用。核对持久附件摘要、调用 ID、压缩记录和重开结果。
- **D-07.4** 验收同时检查静态启动入口、从启动到退出的进程创建记录和真实交互。覆盖空白、历史、多窗口、切换、审批、提问、轨迹、设置、插件启停、MCP、定时任务、异常恢复和退出。核对首次可操作时间、进程树内存、菜单变更重开、单次写入和迟到事件。任何瞬时违例、仅占位、禁用功能或测试替身均不能通过产品验收。既有违例在 M1-RT 逐项消除，禁止扩大范围。
- **D-07.5** 2026-12-19 · [P-0013](../proposal/0013-full-plugin-defined-ui.md)。全部业务界面布局与交互表面（左侧栏、会话头、全局三栏与响应式布局、右侧栏、设置、消息与工具卡片）统一由锁定版上游 DSH React Client 插件在进程内 `dshr-node-ui` 驱动，复用共享已校验 `Archive` 单例与编译脚本缓存，不再在 Rust 或适配脚本中重写品牌、设置入口、会话头 Tab、活动下拉菜单或右侧业务面板。Rust/GPUI 仅保留操作系统宿主壳（Windows 自定义标题栏与菜单、原生系统文件/目录对话框、单实例管理）与原子原生叶节点（Windows CJK IME `Input`/`Textarea`、`Markdown`/高亮/公式叶节点、GPUI 原生虚拟列表容器原语、`vt100` 终端画布、隔离 CEF `SidebarWebView` 网页视口、WinRT PDF 页图栅格化）。验收涵盖边界测试（`runtime-boundary.test.mjs`）、React 兼容与嵌入 `libnode` 回归（`check-embedded-react.mjs`）、Rust 桌面单测与构建、单进程冷启动以及启动与滚动回归核对。

## 基线和兼容矩阵

Windows 开发构建已接入 0.3.0-rc.1，见 [S-0003 UC-R6](0003-upstream-compatibility.md) 和 [UC 候选兼容矩阵](../progress/upstream-compatibility.md)。发布验收基线仍为 0.2.2-rc.5。旧版静态命令和回合缓存只适用于对应版本。

### M0.1 锁定版本

| 项目 | 基线及验证方法 |
| --- | --- |
| 上游源码 | `dsh-v0.2.2-rc.5`，commit `9c2670d3bce5275e0d1610272958121af87787bb`，由上游 Git tag 解析。[官方发布](https://github.com/deepseek-ai/deepseek-harness/releases/tag/dsh-v0.2.2-rc.5) |
| CLI | npm `@deepseek-ai/dsh@0.2.2-rc.5`，执行 `dsh --version` 得到 `0.2.2-rc.5`。验证宿主使用 `@deepseek-ai/cordis@4.1.0`。 |
| Desktop | 官方 stable 渠道 Windows x64 的 `0.2.2-rc.5` 构建。安装包 SHA-512 与发布清单一致。解包确认 `dsh-desktop` 和内置 CLI 均为 `0.2.2-rc.5`，内置 Node 为 `24.21.0`，pnpm 为 `11.28.5`，Desktop Host 协议为 `4`。 |

M0 以锁定 CLI 的 `headless` 默认 profile 为 Base 兼容参考。官方 CLI 配置转储包含 101 个顶层插件条目，保留了条件启用表达式和 Headless 覆盖。该转储记录配置组合，运行时可用性按实际启动和功能用例确认。发布证据包含 npm 包完整性值、安装包来源与校验值，以及解包读出的运行时信息。[基线证据](../progress/evidence/m0.1/baseline.json) · [默认配置转储](../progress/evidence/m0.1/headless-default.yml)

### 插件兼容矩阵

矩阵每行对应一个可验收功能或插件包，同一包的 Host 和 Client 分列。按 `未验证`、`原包兼容`、`经适配运行`、`原生替代`、`部分可用`、`未覆盖` 记录结果，并附失败原因、复现步骤和证据。原包兼容指固定版本的上游包以原产物加载，相关场景通过。经适配运行指需要项目维护的 shim 或专用承载，相关场景通过。原生替代指原生实现通过同一行为用例。出现多种实现时记录各实现实际结果和默认选用项。

| Base 条目 | Host | Client | 证据 |
| --- | --- | --- | --- |
| `session-title` · `@deepseek-ai/dsh-session-title@0.2.2-rc.5` | `部分原生`。显式 DSH profile 的首次临时标题由 Rust 根据已提交的用户消息生成。改名和刷新使用经适配的原包。Rust Cordis 根据 `sessions`、`sessionProjections`、`agents` 和执行器就绪状态激活原包。 | `未验证` | [原包探针](../progress/evidence/m0.1/session-title.json) · [标题行为对照](../progress/evidence/m0.5/auto-title-interop.json) |
| `session-title-llm` · `@deepseek-ai/dsh-session-title-first-prompt-llm@0.2.2-rc.5` | `经适配运行`。标题请求用独立的按需 Node 进程运行锁定原包。首条输入自动生成、显式刷新、回退、手动固定及官方续写见 R-22。 | — | [原版及混合版对照](../progress/evidence/m0.5/auto-title-interop.json) |
| `session-persistence-jsonl` · `@deepseek-ai/dsh-session-persistence-jsonl@0.2.2-rc.5` | `Windows CLI 原生替代`。v0–v4、两种编码、跨工作区查询、事件关系校验、恢复和延迟发布通过对照。同一 profile 可切回原包。原版 `session-title` 的事件由选定后端提交并确认。 | — | [会话日志规格](0002-session-log.md) · [同 profile 切换](../progress/evidence/m0.4/session-profile-interop.json) · [实时路由对照](../progress/evidence/m0.4/session-live-interop.json) |
| `session-projection` · `@deepseek-ai/dsh-session-projection@0.2.2-rc.5` | `部分原生`。Rust Core 按已提交历史维护标题、工作目录和待办，`projections` 可切回 Node 原包。已有 Node 工具使用原版注册表，通用投影注册仍待兼容验收。 | — | [快照契约](0002-session-log.md#内置会话投影) · [逐次对照](../progress/evidence/m0.5/session-projection-interop.json) |
| `session-projection-cache`、`storage`、`storage-json`、`storage-domain` · `0.2.2-rc.5` | `原包互操作基线`。原版 Node 按默认 JSON 后端保存和重开检查点。Rust 写入的标准 v4 事件可由原包接续投影，检查点不适用或缓存文件无效时按 SL-55 回退。覆盖标题、当前目录及待办。 | — | [SL-55](0002-session-log.md#内置会话投影) · [跨进程对照](../progress/evidence/m0.5/session-projection-cache-cross-process.json) |
| `session-query-sqlite` · `@deepseek-ai/dsh-session-query-sqlite@0.2.2-rc.5` | `部分原生`。Windows CLI 标准配置的会话列表、元数据过滤、标题和完整会话的消息表面由 Rust 按需读取。事件窗口、关系及 SQLite 检索使用锁定原包，继续遵循同一 profile 和索引策略。 | — | [查询契约](0002-session-log.md#原包会话查询) · [原生及原包对照](../progress/evidence/m0.5/cli-native-query-ab.json) |
| `llm-deepseek` · `@deepseek-ai/dsh-llm-deepseek-api-key@0.2.2-rc.5` | `部分可用`。Windows 原生 CLI 支持文本、思考、客户端工具回填、用量与取消、R-21 的 Messages 内联图片，以及 R-27 可选的 Files 图片传输。动态配置、配额清理、其他媒体和路由语义待验收。 | — | [思考流互操作](../progress/evidence/m0.5/cli-thinking-interop.json) · [Files 互操作](../progress/evidence/m0.5/deepseek-files-package-proof.json) |
| `session-log-deepseek`、`deepseek-llm-api-extensions` · `0.2.2-rc.5` | `部分原生`。Windows CLI 以 R-42 显式启用会话日志字段，覆盖主模型及手动压缩、分页、回执和官方日志双向续跑。辅助模型调用、动态贡献者和上传排除规则待验收。 | — | [上传互操作](../progress/evidence/m0.5/session-upload-package-proof.json) · [官方请求元数据对照](../progress/evidence/m0.5/shipped-plan-mode-metadata-ab.json) |
| `llm-retry` · `@deepseek-ai/dsh-llm-retry@0.2.2-rc.5` | `Windows Messages 路径原生替代`。遵循锁定 API Key 提供商的策略。验证限流、临时失败、取消、工具仅派发一次，以及带重试日志的会话在官方 Headless 和 Rust 之间续跑。可见文本输出后发生故障时结束当前步。 | — | [原版对照](../progress/evidence/m0.5/cli-retry-headless.json) · [回环复现脚本](../../tools/m0.2/cli-retry.mjs) |
| `agent-instructions` · `@deepseek-ai/dsh-agent-instructions@0.2.2-rc.5` | `Windows CLI 常用路径原生替代`。Rust 处理授权发现、渲染和增量更新，在同 profile 上可切换原包。预算裁剪、同一步多个文件结果等使用原包。验证全局与项目文件、同回合工具触发的变化和双向续跑。 | — | [原包、官方与原生同机对照](../progress/evidence/m0.5/cli-native-workspace-instructions.json) |
| `skill`、`skill-filesystem`、`tool-skill` · `0.2.2-rc.5` | `Windows CLI 标准文件技能默认由 Rust 执行`。覆盖文件发现、排序、目录事件、用户与模型调用及正文渲染。保留锁定原包后端。其他插件注册的技能提供方随各插件验收。 | — | [文件技能原生及原包对照](../progress/evidence/m0.5/cli-native-skills-ab.json) |
| `headless-startup`、`headless-runner` · `0.2.2-rc.5` | `Windows CLI 一次性执行和事件输出由 Rust 实现`。兼容标准输入、会话接管及已提交事件 JSON Lines。支持字面权限 preset、审批策略覆盖、一层单次委托的等待及取消和标准文件工具的额外写入目录。 | — | [事件与接管对照](../progress/evidence/m0.5/cli-headless-stream-ab.json) · [权限及审批参数](../progress/evidence/m0.5/custom-permission-package-proof.json) · [单次委托](../progress/evidence/m0.5/subagent-spawn-package-ab.json) · [额外目录用例](../../tools/m0.5/additional-write-roots-headless.mjs) |
| `attachment-local` · `@deepseek-ai/dsh-attachment-local@0.2.2-rc.5` | `部分原生`。满足 R-23 的新图由 Rust 验证并入库，标准存量对象按 R-21 直接投影。转换、缓存变体及自定义接纳配置可用锁定原包。官方 Headless 可在同一 DSH Home 接管。 | — | [首次入库对照](../progress/evidence/m0.5/cli-native-image-ingest-ab.json) · [存量图片投影](../progress/evidence/m0.5/cli-native-image-projection-ab.json) |
| `tool-todo` · `@deepseek-ai/dsh-tool-todo@0.2.2-rc.5` | `Windows CLI 标准配置原生替代`。Rust 对照两种并行策略的原包定义、参数错误、顺序和提交。可在同一会话切回原包，定制依赖继续由 Node 承载。 | — | [原生与回退对照](../progress/evidence/m0.5/todo-native-interop.json) · [原包工具链](../progress/evidence/m0.5/tool-chain-interop.json) |
| `tool-fs-search` · `@deepseek-ai/dsh-tool-fs-search@0.2.2-rc.5` | `Windows CLI 工作区内原生替代`。`glob` 和 `grep` 默认 Rust，同 profile 可切回原包。两端沿用同一 ripgrep、路径授权、会话工作目录、溢出文件和事件记录。 | — | [同 profile 切换](../progress/evidence/m0.5/fs-search-spill.json) · [取消回收](../progress/evidence/m0.5/fs-search-cancel.json) |
| `tool-fs` · `@deepseek-ai/dsh-tool-fs@0.2.2-rc.5` | `Windows CLI 标准文件路径原生替代`。`read`、`write` 和 `edit` 默认 Rust，同 profile 可分别切回原包。`read_image` 按 R-26 接入标准图片、内联回填和原包归一化，可选择 R-27 的 Files 传输。定制写入依赖继续用 Node。补丁待兼容验收。 | — | [同 profile 读取对照](../progress/evidence/m0.5/fs-read-native.json) · [图片工具对照](../progress/evidence/m0.5/tool-fs-read-image-package-proof.json) · [写入和编辑原生对照](../progress/evidence/m0.5/fs-mutation-native.json) |
| `fs-observation-policy` · `@deepseek-ai/dsh-fs-observation-policy@0.2.2-rc.5` | `Windows CLI 部分原生`。R-43 支持读取后的文件版本检查。原包文本工具由同一 Rust 观察状态约束。补丁、移动和删除的意图仍待验收。 | — | [解包对照](../progress/evidence/m0.5/fs-observation-package-proof.json) |
| `tool-working-directory` · `@deepseek-ai/dsh-tool-working-directory@0.2.2-rc.5` | `Windows CLI 标准配置原生替代`。保持原版 schema、参数错误和目录结果。目录状态和通知使用同一 v4 事件。定制工具依赖或手动切回由原包执行。 | — | [行为与同构建 A/B](../progress/evidence/m0.5/native-working-directory-interop.json) · [千轮官方对照](../progress/evidence/m0.5/cli-directory-native-headless.json) |
| `system-prompt` · `@deepseek-ai/dsh-system-prompt@0.2.2-rc.5` | `Windows CLI 基础提示原生实现`。显式 DSH profile 下，Rust 生成身份、persona、已授权文件工具提示、工具顺序和目录上下文，接续时可更新其生成的提示。其他插件的段落注册待兼容验收。 | — | [动态提示和原版接管对照](../progress/evidence/m0.5/dynamic-prompt-interop.json) |
| `agent` · `@deepseek-ai/dsh-agent@0.2.2-rc.5` | `部分原生`。Rust Core 在已提交历史上跟踪回合边界并驱动标准 CLI 的运行、停止和恢复。原包 `agents` 服务继续由 Node 兼容执行器装配。已验证锁定包的注册、撤销、运行中的停止和异步调用来源。通用原包 factory、作用域钩子及 Workspace 停止接口仍走原版。 | — | [SL-56](0002-session-log.md#v4-事件接纳与关系校验) · [原包注册表](../progress/evidence/m0.5/agent-registry-baseline.json) |
| `agent-loop` · `@deepseek-ai/dsh-agent-loop@0.2.2-rc.5` | `Windows CLI 部分原生`。Rust 重放压缩历史、系统提示及目录通知，记录模型和工具边界。动态系统提示支持 Rust 生成的历史，Flash 工具增删按请求能力投影。通用原包钩子待验收。 | — | [请求边界和配置对照](../progress/evidence/m0.5/request-boundary-interop.json) · [原版工具历史投影](../progress/evidence/m0.5/tool-history-interop.json) |
| `agent-default-model` · `@deepseek-ai/dsh-agent-default-model@0.2.2-rc.5` | `Windows CLI 部分原生`。显式 profile 为 DeepSeek API Key 路径提供默认模型和档位，与 CLI 覆盖和已存同路由档位一起解析。实时设置编辑及其他路由仍待验收。 | — | [锁定原版配置对照](../progress/evidence/m0.5/request-boundary-interop.json) |

原包的 `rename()` 要求传入 `sessions` 持有的同一 `Session` 实例。实测仅含相同 ID 的对象被拒绝，真实实例可同步写入 `session/title` 并更新标题投影。`llm/stream` 中间件在 Cordis 内同步调用下一层一次，返回同一异步流，卸载时移除。兼容边界应通过本地 IPC 传递会话 ID 和数据，由 Node 宿主解析活对象并执行同步 hook。当前结果覆盖这一原包及其注入路径。完整 profile 的运行时激活、通用 IPC 协议、停止和异常恢复仍需独立验收。[原包源码](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/packages/session/session-title/src/index.ts)

### M1 Desktop 插件验证

2026-12-13 · [M1.2-PAR-02](../progress/m1.md#m12-par-02-windows-sandbox-五项对照) · Windows Sandbox 内锁定版空白、输入、恢复历史、斜杠和只读切换的基本操作通过，五项视觉对照失败。原版显示三种权限，当前产品显示两种。沿用 D-07 运行时与授权边界。

2026-12-13 · [M1-RT-04 运行时验证汇总](../progress/m1.md#m1-rt-04-运行时验证汇总) · 锁定 Desktop 0.2.2-rc.5，17 组归档、58 次产品 Job。普通空白、千轮历史输入和内置菜单均单进程。业务差异见汇总，M1 仍开放。

2026-12-13 · [M1-RT-04 窗口隔离与主实例复验](../progress/m1.md#m1-rt-04-窗口隔离与主实例复验) · 交付版同目录重复入口恢复原窗口，另用双 GPUI 窗口验证共享 JS 运行时与关闭隔离。

2026-12-13 · [M1-RT-04 真实图片接纳与上下文溢出](../progress/m1.md#m1-rt-04-真实图片接纳与上下文溢出) · 灰度 PNG 归一化、原生 PNG 超限后压缩一次与重开均对齐。产品多一次模型超时重试。

2026-12-13 · [M1-RT-04 真实工作目录变更与重开](../progress/m1.md#m1-rt-04-真实工作目录变更与重开) · 两端各一次 working_directory 调用和一次目录变更，重开无重复写入。

2026-12-13 · [M1-RT-04 预设中的文件工具注册](../progress/m1.md#m1-rt-04-预设中的文件工具注册) · 四组请求核对图片和目录参数，minimal 工具名集合相同，standard 仍差两项。

2026-12-13 · [M1-RT-04 中止修复后的输入复测](../progress/m1.md#m1-rt-04-中止修复后的输入复测) · 空白和千轮历史输入复测，8 次产品启动到退出均为单进程。

2026-12-13 · [M1-RT-04 原版审批与中止回执](../progress/m1.md#m1-rt-04-原版审批与中止回执) · 中止审批时返回 ABORTED。允许、拒绝、取消及只读写入的工具结果已对照，临时父目录读取仍有权限差异。

2026-12-13 · [M1-RT-04 存量会话的回合预设](../progress/m1.md#m1-rt-04-存量会话的回合预设) · 旧会话按当前默认预设装配工具，不补写选择。四组投递与重开无重复，保留工具清单差异。

2026-12-13 · [M1-RT-04 真实提问对照与后台回执](../progress/m1.md#m1-rt-04-真实提问对照与后台回执) · Desktop 0.2.2-rc.5 双端提问参数、选择和回复一致。产品切走后原会话完成，相邻历史不变，重开仅 dshr.exe。

2026-12-13 · [M1-RT-04 真实模型调用只读文件服务](../progress/m1.md#m1-rt-04-真实模型调用只读文件服务) · Desktop、dsh-mcp-manager 0.2.2-rc.5 双端真实模型各调一次只读 MCP 工具并取回同一随机值。首轮互斥参数冲突另存。产品重开只创建 dshr.exe。

2026-12-13 · [M1-RT-04 真实模型文件审批与重开](../progress/m1.md#m1-rt-04-真实模型文件审批与重开) · Desktop 0.2.2-rc.5 本地模型五组文件权限交互，真实允许一次、关窗取消、拒绝及两组直接拒绝。修复恢复工作区变更时的多余执行器，五次重开均为单进程。

2026-12-13 · [M1-RT-04 代码历史单进程恢复](../progress/m1.md#m1-rt-04-代码历史单进程恢复) · Desktop 0.2.2-rc.5 代码块恢复移除专用 Node，单进程退出，JSON 代码区域像素一致。13 种语言样例对照通过，C++ 冷编译仍慢。

2026-12-13 · [M1-RT-04 真实模型提问与重开](../progress/m1.md#m1-rt-04-真实模型提问与重开) · 锁定 0.2.2-rc.5。产品单次提问和回答、重开无重放已验证。独立原版未触发提问卡。

2026-12-13 · [M1-RT-04 真实模型流式回合与错误分类](../progress/m1.md#m1-rt-04-真实模型流式回合与错误分类) · 锁定 0.2.2-rc.5。真实模型流式文本在产品完成，原版同题报错。无效工具输入已在产品记录 MALFORMED_RESPONSE，未派发。

2026-12-13 · [M1-RT-04 并发入口与崩溃重开](../progress/m1.md#m1-rt-04-并发入口与崩溃重开) · 同目录并发入口各自独立跟踪，产品强制退出后可重开，原版重复启动恢复同一窗口。

2026-12-13 · [M1-RT-04 只读 MCP 服务发现与释放](../progress/m1.md#m1-rt-04-只读-mcp-服务发现与释放) · 锁定 0.2.2-rc.5，延迟唤醒的 10 个只读 MCP 工具及参数一致，立即到期的原版首回合目录不同。

2026-12-13 · [M1-RT-04 缺少凭据时的定时唤醒](../progress/m1.md#m1-rt-04-缺少凭据时的定时唤醒) · 锁定版 0.2.2-rc.5 缺密钥提醒只消费一次，无模型连接，错误码和重启记录一致。

2026-12-13 · [M1-RT-04 到期提醒投递与重启去重](../progress/m1.md#m1-rt-04-到期提醒投递与重启去重) · 锁定版 0.2.2-rc.5 对照到期投递、停止、重启和原包日志回读，离线重试场景通过，缺凭据时的唤醒仍有差异。

2026-12-13 · [M1-RT-04 调度执行器异常恢复](../progress/m1.md#m1-rt-04-调度执行器异常恢复) · 锁定 0.2.2-rc.5，真实产品强制退出调度执行器，验证活动订阅恢复一次、重复失败提示和仅暂停时不重启。

2026-12-13 · [M1-RT-04 定时任务暂停和重开](../progress/m1.md#m1-rt-04-定时任务暂停和重开) · 锁定版 0.2.2-rc.5 的未来任务暂停和重开，恢复仅暂停任务的会话不预启调度执行器。

2026-12-13 · [M1-RT-04 设置和插件启停](../progress/m1.md#m1-rt-04-设置和插件启停) · 锁定版 0.2.2-rc.5 设置和内置实验插件变更、重开、停用通过，未覆盖全部设置项。

2026-12-13 · [M1-RT-04 会话切换与轨迹](../progress/m1.md#m1-rt-04-会话切换与轨迹) · 锁定 Desktop 0.2.2-rc.5 及交付版在 1000 轮轨迹中均可见末轮。可见行数及加载历史时的初始化事件有差异。

2026-12-13 · [M1-RT-04 主实例所有权](../progress/m1.md#m1-rt-04-主实例所有权) · D-07.1a 同目录重复启动时恢复已有窗口，与锁定版 Desktop 0.2.2-rc.5 一致。

2026-12-13 · [M1-RT-04 权限与推理等级菜单](../progress/m1.md#m1-rt-04-权限与推理等级菜单) · 锁定版 Desktop 0.2.2-rc.5 和交付版均可改为只读并重开。隔离空白配置的默认模型显示有差异。

2026-12-13 · [M1-RT-04 交付版输入与进程树](../progress/m1.md#m1-rt-04-交付版输入与进程树) · 锁定版 Desktop 0.2.2-rc.5 空白和 1000 轮历史对照。交付版八次从启动、输入到退出均只创建一个进程。D-07.4 其余交互待验。

2026-12-13 · [M1-RT-03 装配与恢复验收](../progress/m1-rt-03-audit.md#2026-12-13-装配与恢复验收) · 锁定版 Desktop、CLI、dsh-tools、dsh-system-prompt、dsh-plugin-manager 0.2.2-rc.5，Cordis 4.1.0。原包审批、启停、重选、故障后恢复订阅及卸载有独立证据。D-07.4 全过程原版行为和性能对照由 RT-04 验收。

2026-12-13 · [M1-RT-03 共用回合执行器与 QuickJS 兼容性](../progress/m1.md#m1-rt-03-共用回合执行器与-quickjs-兼容性) · 0.2.2-rc.5 标准无工具回合与三回合 MCP 各观察到一个 Node 插件执行器。QuickJS 的 UTF-8 跨块解码与 Node 对照通过。七类内置 Client、文档及 Office 回归通过。

2026-12-13 · [M1-RT-03 产品移除旧宿主](../progress/m1.md#m1-rt-03-产品移除旧宿主) · 锁定版 0.2.2-rc.5 工作区与手动终端走 GPUI 和 Core，跨会话隔离及关闭通过。产品三次冷启动均无子进程。完整界面对齐仍待验证。

2026-12-13 · [M1-RT-03 文件预览退出旧侧栏](../progress/m1.md#m1-rt-03-文件预览退出旧侧栏) · 锁定版 Word 和 PowerPoint 转换、XLSX 双表切换和公式验证通过，复杂格式未验收。

2026-12-13 · [M1-RT-03 PDF 预览脱离旧宿主](../progress/m1.md#m1-rt-03-PDF 预览脱离旧宿主) · 锁定版本 0.2.2-rc.5。PDF 从 CEF 分流改为共享文档 Client 和 Windows 原生渲染。测试覆盖两页像素、页码、宽高比、取消、越界、无效输入与过期页面回执。

2026-12-13 · [M1-RT-03 子会话直接订阅 Rust 回合](../progress/m1.md#m1-rt-03-子会话直接订阅 Rust 回合) · 锁定版 0.2.2-rc.5 子智能体目录和工作流成员直接进入 GPUI。隐藏窗口覆盖记录、流式响应、嵌套切换、续聊、排队、中断。独立对照保留原版会话界面，全路径验收待完成。

2026-12-13 · [M1-RT-03 普通设置入口移出旧宿主](../progress/m1.md#m1-rt-03-普通设置入口移出旧宿主) · 锁定版 0.2.2-rc.5 的普通设置入口验证登录按钮、工作视图写入与重开、模型密钥遮罩及插件搜索。上游对照与产品进程记录分开，未验收全量设置。

2026-12-13 · [M1-RT-03 共享服务订阅与账号授权回调](../progress/m1.md#m1-rt-03-共享服务订阅与账号授权回调) · 原版账号服务和凭据提供者完成本机模拟登录、取消、退出与状态订阅。账号界面和普通设置入口尚待接入。

2026-12-13 · [M1-RT-03 按导出名装配设置控制器](../progress/m1.md#m1-rt-03-按导出名装配设置控制器) · 原版模型设置 Client、控制器按导出名加载、合成密钥读写边界和 GPUI 密码遮罩通过。尚未切换普通设置按钮。

2026-12-13 · [M1-RT-03 Core 按服务名绑定依赖](../progress/m1.md#m1-rt-03-Core 按服务名绑定依赖) · 锁定版双扩展私有服务隔离、定时存储依赖、投递、MCP 图片与插件清单通过。普通设置与会话侧栏仍待切换。

2026-12-13 · [M1-RT-03 兼容模型复用 Core 执行器](../progress/m1.md#m1-rt-03-兼容模型复用 Core 执行器) · 兼容模型目录和推理复用同一 Core 执行器，验证凭据隔离、取消、过期调用拒绝及另一模型的流式回复。

2026-12-13 · [M1-RT-03 活动页面的 MCP 归属](../progress/m1.md#m1-rt-03-活动页面的 MCP 归属) · 页面开关不再切换 MCP 所有者，Core 在普通设置和会话侧栏打开期间及关闭后均完成真实 stdio 调用。旧页面仍触发完整 Host。

2026-12-13 · [M1-RT-03 管理页跟随 Core 配置变更](../progress/m1.md#m1-rt-03-管理页跟随 Core 配置变更) · 管理页在同一实例内响应配置变化，验证停用、恢复、拒绝旧写入及关闭释放，活动插件热装卸另计。

2026-12-13 · [M1-RT-03 变更审阅与停靠文件预览](../progress/m1.md#m1-rt-03-变更审阅与停靠文件预览) · 历史审阅、普通文件链接和停靠预览走进程内 Client，Windows Job 未见旧 Host。浏览器文档另计。

2026-12-13 · [M1-RT-03 管理页复用 Core 配置表单](../progress/m1.md#m1-rt-03-管理页复用 Core 配置表单) · 锁定版 0.2.2-rc.5 管理页从实际侧栏打开、保存 Agent 循环配置、查看终端配置、回到清单和启停插件，未启动官方 Host。

2026-12-13 · [M1-RT-03 进程内设置分区和插件清单](../progress/m1.md#m1-rt-03-进程内设置分区和插件清单) · 锁定版 0.2.2-rc.5 设置 Client 按 profile 装配，实测全局与会话插件清单、跨页搜索、关闭重开和停用。普通设置入口尚未切换。

2026-12-13 · [M1-RT-03 Core 设置路径编辑与分区版本](../progress/m1.md#m1-rt-03-Core 设置路径编辑与分区版本) · 锁定版设置路径编辑、跨分区保存、权限重置及 MCP 配置校验通过。仅验证服务与已有进程内表单，普通设置入口仍依赖旧 Host。

2026-12-13 · [M1-RT-03 删除无会话的兼容挂载](../progress/m1.md#m1-rt-03-删除无会话的兼容挂载) · 锁定版 0.2.2-rc.5 的侧栏重开、MCP 交接、动态插件本地及独立上游对照通过。旧 Host 仍在设置和会话侧栏启动，D-07 未通过。

2026-12-13 · [M1-RT-03 移除旧 Host 模式目录写入](../progress/m1.md#m1-rt-03-移除旧 Host 模式目录写入) · 原版目录与 Rust 声明对照，验证默认模式、显式选择、首轮锁定及旧目录隔离。

2026-12-13 · [M1-RT-03 删除侧栏磁盘会话镜像](../progress/m1.md#m1-rt-03-删除侧栏磁盘会话镜像) · 文件、终端和会话列表共用 Core 只读投影，无侧栏磁盘镜像。旧 Host 仍存在。

2026-12-13 · [M1-RT-03 设置弹窗与表单](../progress/m1.md#m1-rt-03-设置弹窗与表单) · 锁定版设置客户端在进程内挂载，验证常规开关写入与重开。普通入口尚未切换。

2026-12-13 · [M1-RT-03 设置声明与写入](../progress/m1.md#m1-rt-03-设置声明与写入) · 0.2.2-rc.5 默认设置声明读取、主题更新、合成密钥脱敏及并发冲突拒绝。未覆盖全局设置窗口。

2026-12-13 · [M1-RT-03 插件管理菜单切换](../progress/m1.md#m1-rt-03-插件管理菜单切换) · 0.2.2-rc.5 左栏插件入口验证清单、详情、启停、注册表安装和关闭。旧 CEF 管理页路由已移除，设置及会话侧栏仍可触发官方 Host。

2026-12-13 · [M1-RT-03 动态插件注册与撤销](../progress/m1.md#m1-rt-03-动态插件注册与撤销) · 0.2.2-rc.5 的动态插件运行器由 Rust Core 根统一租用。验证跨视图共享、原路径内容变化后拒绝调用、停用再启用的 ESM 入口更新和旧句柄撤销。

2026-12-13 · [M1-RT-03 注册表包生命周期](../progress/m1.md#m1-rt-03-注册表包生命周期) · 锁定版 0.2.2-rc.5 的未启用注册表包安装、更新、失败回滚、移除和预检取消。直接打开 GPUI 管理面板验证安装，普通菜单及活动插件热装卸待验。

2026-12-13 · [M1-RT-03 包来源与版本查询](../progress/m1.md#m1-rt-03-包来源与版本查询) · 锁定版添加插件弹窗读取注册表，本地注册表验证安装前检查、取消与版本查询。安装与回滚未覆盖，普通菜单仍触发官方 Host。

2026-12-13 · [M1-RT-03 管理器装配归入 Core](../progress/m1.md#m1-rt-03-管理器装配归入-core) · 锁定版清单、包详情和启停使用 Core 服务图，验证普通调用拒绝、失败清理及与定时订阅共存。GPUI 面板为直接打开，普通菜单仍依赖旧 Host。

2026-12-13 · [M1-RT-03 全局页面关闭与 MCP](../progress/m1.md#m1-rt-03-全局页面关闭与-mcp) · 未连接会话时退出全局页面，验证旧进程释放、立即重开及后续回合的 MCP 工具结果。已连接会话和仍打开的旧全局页面仍依赖官方 Host，D-07 未通过。

2026-12-13 · [M1-RT-03 调度所有权](../progress/m1.md#m1-rt-03-移除定时任务的-host-转交) · GPUI 任务管理器与任务详情统一使用 Core 装配的原版调度服务。验证设置启动前后复用通道、暂停落盘、投递及旧侧栏无调度接口。设置仍启动旧 Host，D-07 未通过。

2026-12-13 · [M1-RT-03 历史读取](../progress/m1.md#m1-rt-03-移除历史读取镜像) · 选中会话和获准的子会话从 Core 接收已提交事件，分支直接读取 Core 创建的日志。独立对照保留磁盘快照。终端和文件仍有选中会话副本，D-07 未通过。

2026-12-13 · [M1-RT-03 侧栏子会话投影与重开](../progress/m1.md#m1-rt-03-侧栏子会话投影与重开) · 验证嵌套历史、越界会话拒绝、终端和文件作用域。选中会话仍有兼容副本，旧进程仍在。

2026-12-13 · [M1-RT-03 工具调用的只读会话投影](../progress/m1.md#m1-rt-03-工具调用的只读会话投影) · 标准与程序化调用、子会话、模型图片准入及定时工具。仅独立用例用于进程验证，未关闭侧栏 Host 违例。

2026-12-12 · [M1-RT-03 随包详情与文档预览](../progress/m1.md#m1-rt-03-随包详情与文档预览) · 直接挂载原版页面，验证安装包文档与相对图片、错误重试及退出清理。未覆盖在线包及普通入口。

2026-12-12 · [M1-RT-03 插件管理主面板与随包启停](../progress/m1.md#m1-rt-03-插件管理主面板与随包启停) · 验证原版 Client 直接挂载、随包开关、过期回执及关闭释放。普通入口和完整包管理未验收。

2026-12-12 · [M1-RT-03 Core 提交插件配置](../progress/m1.md#m1-rt-03-core-提交插件配置) · 后端启停验证覆盖恢复默认、受保护项、过期快照和配置保留，原包返回需要重启。未覆盖管理页面切换和热更新。

2026-12-12 · [M1-RT-03 原包清单只读查询](../progress/m1.md#m1-rt-03-原包清单只读查询) · 复核 202 条 profile 声明及 24 个包，覆盖读取补丁、拒绝未知条件和管理授权撤销。仅验证后端查询。

2026-12-12 · [M1-RT-03 通用执行器移除 JS 根](../progress/m1.md#m1-rt-03-通用执行器移除-js-根) · 桌面共享执行器与七条后端脚本链复用调用上下文。覆盖父子卸载、模型流、标题、附件、命令和协作。CLI 的完整 profile 装配和旧侧栏另计。

2026-12-12 · [M1-RT-03 桌面执行器移除 JS 根](../progress/m1.md#m1-rt-03-桌面执行器移除-js-根) · Rust 指定每项注册可调用的服务，锁定版原包直接执行。验证动态扩展不能读取未授权服务，子插件卸载后不再收到事件。仅覆盖 desktop_shared 执行链。

2026-12-12 · [M1-RT-03 注册生命周期](../progress/m1.md#m1-rt-03-注册生命周期) · 锁定版共享执行器验证 Rust 装卸决定、重叠授权、重复订阅和失效。官方 Loader 仍依赖 JS Context，旧侧栏启动链仍在。

2026-12-12 · [M1-RT-03 自动化主页面](../progress/m1.md#m1-rt-03-自动化主页面) · 锁定版主页面和任务标签使用进程内 React。验证冷开、搜索、创建表单、暂停写入与过期回执。旧侧栏已启动时仍有服务交接。

2026-12-12 · [M1-RT-03 动态插件直接调用](../progress/m1.md#m1-rt-03-动态插件直接调用) · 对照锁定版原包的运行、审批、跨版本授权、调用、停止及卸载。GPUI 动态主题用例仅启动一个共享 JS 执行器。未覆盖所有第三方来源和异常恢复。

2026-12-12 · [M1-RT-03 会话投影直读](../progress/m1.md#m1-rt-03-会话投影直读) · 锁定版动态 Client 读取 Rust 会话标题、计划与待办，验证重命名、作用域与卸载。动态插件注册运行仍使用旧服务。

2026-12-12 · [M1-RT-03 动态回合装配](../progress/m1.md#m1-rt-03-动态回合装配) · 锁定版四个内置预设及自定义预设的回合工具授权、撤权与已提交消息验证。配置变化后的 GPUI 发送没有启动旧 Host。旧页面、第三方入口及其他 JS 执行器尚未通过 D-07。

2026-12-12 · [M1-RT-03 预设作用域与恢复](../progress/m1.md#m1-rt-03-预设作用域与恢复) · 锁定版验证新增预设、作用域撤销、独立投递及重启去重。验证范围限已登记服务及其预设成员关系。普通动态回合及旧侧栏尚未验收。

2026-12-12 · [M1-RT-03 服务依赖与装配](../progress/m1.md#m1-rt-03-服务依赖与装配) · 锁定版工具服务验证独立的依赖闭包、重复所有权拒绝、并存、授权撤销及最后引用释放。只覆盖已登记的服务，未验收第三方动态注册。

2026-12-12 · [M1-RT-03 Core 根与输入命令](../progress/m1.md#m1-rt-03-core-根与输入命令) · Rust Cordis 根由 Core 管理，持久化和工具服务按作用域发布。锁定版四种预设的命令列表、压缩策略与独立对照一致。JS 侧多上下文、动态回合及全局页面仍待收敛。

2026-12-12 · [M1-RT-03 按预设查询目录](../progress/m1.md#m1-rt-03-按预设查询目录) · 锁定版四种预设的技能列表与原包一致。新增自定义预设可随配置启停文件系统来源。动态命令及第三方来源尚未验收。

2026-12-12 · [M1-RT-03 桌面工具共享执行](../progress/m1.md#m1-rt-03-桌面工具共享执行) · 验证共享进程内的取消隔离、分页、会话切换与终端退出。Web 与 Team 仍共用另一执行器。

2026-12-12 · [M1-RT-03 文件与变更卡片](../progress/m1.md#m1-rt-03-文件与变更卡片) · 已验证生效注册、停用与重新读取，并对照交付物操作和历史变更回放。侧栏和自定义注入仍待验收。

2026-12-12 · [M1-RT-03 共享服务订阅与最后一次卸载](../progress/m1.md#m1-rt-03-共享服务订阅与最后一次卸载) · 核对 MCP 与定时目录并发、唯一订阅、投递回执及重启去重。切换旧侧栏与异常退出仍待验收。

2026-12-12 · [M1-RT-03 官方 Loader 与共享注册表](../progress/m1.md#m1-rt-03-官方-loader-与共享注册表) · 已验证锁定包的依赖注入、共享、撤销及卸载。动态第三方装配和全路径进程验收仍待完成。

2026-12-12 · [M1-RT-03 共享传输与桌面服务审计](../progress/m1-rt-03-audit.md) · 文件引用、应用查询和导出验证单一共享子进程与回收。关联查询仅验证错误隔离，D-07.1 和 D-07.4 仍未通过。

2026-12-12 · [M1-RT-03 模式目录就绪判定](../progress/m1.md#m1-rt-03-模式目录就绪判定) · 已核对内置模式目录及窗口启动进程记录。

2026-12-12 · [M1-RT-03 工作区外单文件预览](../progress/m1.md#m1-rt-03-工作区外单文件预览) · 已验证相对路径与绝对路径下单个文件的读取范围。

2026-12-12 · [M1-RT-03 原版定时插件按需执行](../progress/m1.md#m1-rt-03-原版定时插件按需执行) · 已验证默认配置下原版执行器投递、重开、删除与空闲退出。

2026-12-12 · [M1-RT-03 工作区文件与变更卡片](../progress/m1.md#m1-rt-03-工作区文件与变更卡片) · 已验证工作区文件版本、分页和变更归档与锁定版一致。

2026-12-12 · [M1-RT-03 MCP 单独配置](../progress/m1.md#m1-rt-03-mcp-单独配置) · 对照官方设置产生的服务器列表，验证工具、资源、失效和按需启动。

2026-12-12 · [M1-RT-03 斜杠菜单和命令](../progress/m1.md#m1-rt-03-斜杠菜单和命令) · 已对照四个预设的命令、技能摘要和默认窗口的单次写入。

2026-12-12 · [M1-RT-03 标准回合按需装配](../progress/m1.md#m1-rt-03-标准回合按需装配) · 四种内置预设、工具描述和命令策略已对照锁定版。标准纯文本发送不创建共享 Host 和会话副本。

2026-12-12 · [M1-RT-03 引用和子智能体目录](../progress/m1.md#m1-rt-03-引用和子智能体目录) · 已核对嵌套目录及连接命令服务前的引用菜单。

2026-12-12 · [M1-RT-03 反馈和导出](../progress/m1.md#m1-rt-03-反馈和导出) · 表单读写、重复提交和导出对照已通过。导出器按请求隔离运行。

2026-12-12 · [M1-RT-03 启动和菜单直连 Core](../progress/m1.md#m1-rt-03-启动和菜单直连-core) · 已验证内置菜单写入、本地恢复、Windows 应用发现和断连后 MCP 调用。共享 Host 与会话副本尚待迁出，D-07.1 未关闭。

2026-12-12 · [M1-RT-02 七类界面进程内运行](../progress/m1.md#m1-rt-02-七类界面进程内运行) · D-07.2 的七类内置 React Client 共用同一 Rust JS 线程和运行时。旧矩阵所称 Worker 在产品中对应独立实例。Node 对照仅在测试中启动。D-07.1、D-07.4 尚待 RT-03、RT-04 验收。

2026-12-12 · [M1-RT-02 输入栏提前挂载](../progress/m1.md#m1-rt-02-输入栏提前挂载) · 模型和权限菜单在 Host 连接前可见并可打开。账号与扩展模型目录、选择提交仍依赖兼容服务。

2026-12-12 · [M1-RT-02 首批内嵌界面](../progress/m1.md#m1-rt-02-首批内嵌界面) · 锁定版审批、提问和输入栏通过 Rust 进程内交互测试。权限与模型仍依赖官方 Host。

2026-12-12 · [M1-RT-01 多实例隔离](../progress/m1.md#m1-rt-01-实例隔离与进程边界检查) · 锁定版模型、权限与审批 Client 在同一 JS 运行时中通过内存测试服务验证。产品仍使用旧进程适配器，D-07 全过程验收待完成。

2026-12-12 · [M1.2-PAR-01 组件对照证据](../progress/m1.md#m12-par-01-桌面组件快速对照) · 锁定版侧栏新会话、斜杠菜单与权限选择的 ReactDOM 和 Worker 行为，以及隐藏 GPUI 相对几何。整窗交互和图像仍待验证。

**历史对照（已由 [D-07](#d-07-桌面运行时边界) 替代）** Windows D-02 的原包 UI 共用 GPUI 主窗口中的一个 Kurogane 浏览器和常驻 Web Client。设置、自动化、会话插件、轨迹、变更审阅、子会话和反馈使用锁定版原包的视图和交互。宿主在切换入口和会话时沿用原版浏览器页面和 Desktop profile，并按所选会话绑定 Rust 状态。模式目录未就绪时，原版模式选择器绑定 GPUI 当前草稿，以原包注册表解析有效预设，Rust 将已选值记录到同一草稿。关闭面板保留仍打开的终端与正在运行的自动化。Release 安装版按入口验证仅一个浏览器、无 WebView2 子进程、A→B→A 的 Shell PID 和输出、配置恢复、任务投递及进程树内存。[P-0005](../proposal/0005-m1-desktop-kickoff.md) · [0.2.2 安装与原包验证](../progress/evidence/m1.4/windows-kurogane-only.json) · [模式、团队任务板与评分撤回](../progress/evidence/m1.4/windows-kurogane-remaining-entries.json)

2026-12-06 复用同一份 Windows x64 Release MSI，对锁定版原包实测轨迹跳转、工作区审阅、回复及会话反馈提交、目标编辑、子智能体续接。前四项通过。原版侧栏可见子会话历史，发送续接消息仍失败。每次运行始终只有一个 Kurogane 子窗口和同一个页面。[0.2.2 安装版五项工作流实测](../progress/evidence/m1.3/windows-kurogane-workflows.json)

Windows x64 随包构建 `dsh-v0.2.2-rc.5`。发布标签 commit 为 `9c2670d3bce5275e0d1610272958121af87787bb`，安装包实际记录的 `dshBuildCommit` 为 `3f85d888b1297107937d9bd5b853f7e733e179a4`。锁定运行清单记录 Desktop 默认 Host 的 205 条插件记录、77 个客户端启动入口、16 个可手动启用的随包 Bundle 以及其余目录项。DSHR 回归对照默认记录、客户端启动入口和 Bundle 目录。本表列出已有功能证据的条目，逐项交互仍按 D-02 验收。[随包包清单](../progress/evidence/m1.1/desktop-inventory.json) · [锁定运行清单](../progress/evidence/m1.1/windows-desktop-effective-plugins.json) · [D-02 用例](../progress/m1.md#m11m13--原生入口插件配置与重启)

D-05 记录曾用有效预设的原包命令目录、权限选项和同会话文件引用服务验证原生适配。该实验的 Rust 桌面改动已回退，实施顺序按 D-06 调整。[首批实验记录](../progress/m1.md#m12m13--优先的原生-client-承载)

D-06 首项在 GPUI 主窗口承载未修改的 `dsh-client-ui-approval@0.2.2-rc.5`。Windows 隔离 Rust 会话已覆盖允许、拒绝、待定请求 A→B→A、独立文件写入结果、CEF 模块及子进程采样。原生 Ctrl/Cmd 键仲裁、中文输入法和安装版样式逐屏对照继续核验。[同窗审批记录](../progress/m1.md#m12m13--原版审批借现有-gpui-窗口渲染)

D-06.1 · `dsh-client-ui-input-trigger`、`dsh-client-ui-commands`、`dsh-client-ui-reference`（均为 `0.2.2-rc.5`）· `部分可用`。GPUI 主窗口从原版输入 Slot 接收 React 提交，沿用当前会话的原包命令目录和引用接口。Windows 开发构建验证了 `/plan` 筛选、提交和计划状态，以及 `@` 的目录下钻和带空格的文件引用。[输入菜单回归](../progress/m1.md#m12m13--原版命令和引用直渲-gpui) · [后台布局回归](../progress/m1.md#m12--原版输入菜单后台布局回归)

D-06.2 · `dsh-client-ui-model-selection`、`dsh-client-ui-permission-presets`（均为 `0.2.2-rc.5`）· `部分可用`。GPUI 通过原版 Slot 显示模型、推理档位和会话权限。选型由原版目录验证，权限选项按 Rust Host 可提交的预设公开（现支持 `read-only`、`workspace-write` 与 `danger-full-access`）。[选择器回归](../progress/m1.md#m12m13--原版模型和权限选择直渲-gpui) · [图标与行距回归](../progress/m1.md#m12m13--原版选择器图标与行距) · [后台布局回归](../progress/m1.md#m12--原版输入菜单后台布局回归)

D-06.3 · `dsh-client-ui-user-questions`、`dsh-client-ui-plan`（均为 `0.2.2-rc.5`）· `部分可用`。GPUI 通过原版 Slot 承载待处理计划和提问卡片。计划正文使用原版预览 Slot，答复沿用 Rust 会话请求和续答投影。[Windows 接入记录](../progress/m1.md#m12m13--原版计划审阅和提问直渲-gpui)

D-06.4 · 通用 React 宿主沿用锁定版 Client 装配。`dsh-client-ui-goal` 和 `dsh-client-ui-attachment` 的 `0.2.2-rc.5` 原包在 GPUI 主窗口承载目标和附件 Slot。[目标栏与附件栏实测](../progress/m1.md#m12m13--原版目标栏与附件栏)

D-06.5 · `dsh-client-ui-conversation@0.2.2-rc.5` 注册的 `todo` 和 `queue` Dock 直接在 GPUI 主窗口渲染。[任务清单与队列实测](../progress/m1.md#m12m13--原版任务清单与待发送队列) · [跨会话窗口回归](../progress/m1.md#m12--运行中切换的任务队列和工具卡)

D-06.6 · `dsh-client-ui-tool@0.2.2-rc.5` 注册的工具调用与结果卡片在 GPUI 主窗口渲染，按工具选择原包详情视图。`dsh-client-ui-chat@0.2.2-rc.5` 提供增量参数解析。[工具调用卡片实测](../progress/m1.md#m12m13--原版工具调用和结果卡片) · [跨会话窗口回归](../progress/m1.md#m12--运行中切换的任务队列和工具卡)

D-06.7 · `dsh-client-ui-deliverables@0.2.2-rc.5` 的交付卡和 `present` 工具视图，与 `dsh-client-ui-plan@0.2.2-rc.5` 的计划模式按钮在 GPUI 主窗口直渲。[Windows 交付卡和计划按钮](../progress/m1.md#m12m13--原版文件交付卡和计划模式按钮)

D-06.8 · `dsh-client-ui-agent-preset@0.2.2-rc.5` 的新会话模式菜单和会话标题栏标签在 GPUI 主窗口直渲。[Windows 模式切换和恢复](../progress/m1.md#m12m13--原版-agent-模式选择和标题标签)

D-06.9 · `dsh-client-ui-conversation` 的用户消息正文工厂与 `dsh-client-ui-reference`、`dsh-client-ui-secret-mask`、`dsh-message-quotes` 的 `0.2.2-rc.5` 原包在 GPUI 主窗口直渲已发送消息的正文、引用、引文和凭据控件。[用户消息正文验证](../progress/m1.md#m12m13--原版用户消息正文)

D-06.10 · `dsh-client-ui-chat@0.2.2-rc.5` 的回复正文和推理组件在 GPUI 主窗口直渲。[回复正文和推理验证](../progress/m1.md#m12m13--原版回复正文和推理)

D-06.11 · 原版 `dsh-client-ui-chat`、`dsh-client-ui-attachment` 和 `dsh-client-ui-message-feedback` 的 `0.2.2-rc.5` Client 在 GPUI 主窗口渲染已发用户消息、图片和回复操作。[消息行和操作验证](../progress/m1.md#m12m13--原版消息行和操作)

D-06.12 · `dsh-client-ui-chat@0.2.2-rc.5` 在 GPUI 主窗口渲染会话活动、会话 Token 用量和单轮回复用量。[统计与用量验证](../progress/m1.md#m12m13--原版会话统计和回复用量)

D-06.13 · `dsh-client-ui-chat@0.2.2-rc.5` 在 GPUI 消息区渲染整轮工作过程控件，沿用已接入的原包推理和工具卡。[工作过程实测](../progress/m1.md#m12m13--原版整轮工作过程)

D-06.14 · `dsh-client-ui-chat@0.2.2-rc.5` 在 GPUI 消息区渲染原版轮次标记和问答预览。[轮次导航实测](../progress/m1.md#m12m13--原版轮次导航)

D-06.15 · `dsh-client-ui-conversation@0.2.2-rc.5` 在 GPUI 主窗口渲染原版输入栏布局、发送控件及上下文占用。[输入栏与上下文占用实测](../progress/m1.md#m12m13--原版输入栏和上下文占用)

D-06.16 · `dsh-client-ui-conversation@0.2.2-rc.5` 在 GPUI 输入区直渲原版草稿引用标签，沿用原版 `@` 菜单选中的文件、目录和会话引用。[草稿引用标签实测](../progress/m1.md#m12m13--原版草稿引用标签)

D-06.17 · `dsh-client-ui-chat@0.2.2-rc.5` 在 GPUI 消息区直渲原包逐步工作过程和实时状态，使用现有显示模式和整轮折叠设置。[逐步过程实测](../progress/m1.md#m12m13--原版逐步工作过程)

D-06.18 · `dsh-client-ui-workspace@0.2.2-rc.5` 在 GPUI 左栏直渲原包工作区树、会话行、操作菜单和搜索结果。[Windows 左栏验证](../progress/m1.md#m12m13--原版工作区和会话左栏)

D-06.19 · `dsh-client-ui-open-in-app@0.2.2-rc.5` 在 GPUI 会话标题栏直渲原版应用按钮和菜单，并向左栏会话菜单提供原版应用选项。[Windows 应用打开验证](../progress/m1.md#m12m13--原版在应用中打开)

D-06.20 · `dsh-client-ui-deliverables` 和 `dsh-client-ui-open-in-app` 的 `0.2.2-rc.5` 原包在 GPUI 文件交付卡中直渲应用选择和显示文件位置。[Windows 文件操作验证](../progress/m1.md#m12m13--原版交付卡文件操作)

D-06.21 · `dsh-client-ui-file-actions` 与 `dsh-client-ui-open-in-app` 的 `0.2.2-rc.5` 原包在 GPUI 消息区承载文件右键菜单。[接入与验证记录](../progress/m1.md#m12m13--原版消息区文件右键菜单)

D-06.22 · `dsh-client-ui-attachment` 与 `dsh-client-ui-file-actions` 的 `0.2.2-rc.5` 原包在 GPUI 消息区承载图片右键入口和动作。[接入与验证记录](../progress/m1.md#m12m13--原版消息区图片右键菜单)

D-06.23 · `dsh-message-quotes` 和 `dsh-client-ui-conversation` 的 `0.2.2-rc.5` 原包在 GPUI 主窗口承载选区的引用动作和草稿引文节点。[接入与验证记录](../progress/m1.md#m12m13--原版消息选段与草稿引文)

D-06.24 · `dsh-client-ui-open-in-app` 和 `dsh-client-ui-sidebar-documentpreview` 的 `0.2.2-rc.5` 原包在 GPUI 主窗口承载文本、Markdown、代码和图片浮窗。PDF 与 Office 文件使用现有 CEF 侧边栏预览。[文本浮窗验证](../progress/m1.md#m12m13--原版文件浮窗与行号定位) · [图片和文档验证](../progress/m1.md#m12m13--原版图片浮窗与-cef-文档预览)

D-06.25 · `dsh-client-ui-file-drag@0.2.2-rc.5` 原包承接 GPUI 消息图片、同窗大图和工作区图片浮窗的系统文件拖出。[图片拖出验证](../progress/m1.md#m12m13--原版图片拖出)

D-06.26 · `dsh-client-ui-workspace@0.2.2-rc.5` 原包处理 GPUI 左栏的工作区和会话排序。[左栏拖动验证](../progress/m1.md#m12m13--原版左栏拖动排序)

D-06.27 · GPUI 宿主承接原包文件浮窗的移动和缩放。[文件浮窗布局验证](../progress/m1.md#m12m13--原版文件浮窗移动和缩放)

D-06.28 · `dsh-client-ui-message-feedback@0.2.2-rc.5` 的原包回复评价和会话反馈表单在 GPUI 主窗口直渲。[反馈表单验证](../progress/m1.md#m12m13--原版反馈表单直渲)

D-06.29 · `dsh-client-ui-workspace@0.2.2-rc.5` 的会话改名和活动归档确认弹窗在 GPUI 主窗口直渲。[会话弹窗验证](../progress/m1.md#m12m13--原版会话改名和归档确认)

D-06.30 · `dsh-client-ui-workspace@0.2.2-rc.5` 的归档提示和操作在 GPUI 主窗口直渲。[归档提示验证](../progress/m1.md#m12m13--原版归档提示与撤销)

D-06.35 · `dsh-client-ui-conversation@0.2.2-rc.5`、`dsh-client-ui-workspace@0.2.2-rc.5`、`dsh-client-ui-directory-picker-native@0.2.2-rc.5` 在 GPUI 主窗口承载输入区工作区选择。原包 Worker 验证选中项、按键、目录请求和回执。Windows 菜单定位和系统目录对话框仍待实机验收。[输入区工作区选择验证](../progress/m1.md#m12m13--原版输入区工作区选择)

D-06.36 · `dsh-client-ui-sidebar@0.2.2-rc.5`、`dsh-client-ui-plugin-manager@0.2.2-rc.5`、`dsh-client-ui-schedule@0.2.2-rc.5` 在 GPUI 左栏承载新建会话、插件及自动化任务入口。原包 Worker 和 Rust 帧解码回归通过。窗口内的图标对齐和面板操作仍待实机验收。[左栏入口验证](../progress/m1.md#m12m13--原版左栏主入口)

D-06.37 · `dsh-client-ui-conversation@0.2.2-rc.5` 在 GPUI 主窗口承载空白会话欢迎区。锁定包 Worker 和 Rust 帧解码验证原版标题、版本标记与 SVG 图标的渲染树。欢迎区布局仍待实机验收，`dsh-client-ui-brand-official` 的首页 Canvas 背景待接入。[欢迎区验证](../progress/m1.md#m12m13--原版空白会话欢迎区)

D-06.38 · `dsh-client-ui-subagent@0.2.2-rc.5`、`dsh-client-ui-agent-team@0.2.2-rc.5` 在 GPUI 会话标题区承载原版子智能体目录及团队任务。已验证源会话树隔离、运行态和嵌套子会话的主区及侧栏打开。GPUI 前台弹层及端到端点击仍待实机验收。[子智能体目录验证](../progress/m1.md#m12m13--原版子智能体目录)

D-06.39 · `dsh-client-ui-jobs@0.2.2-rc.5`、`dsh-api-job-controller@0.2.2-rc.5` 在 GPUI 会话标题区承载原版后台作业列表。Worker 验证输出续读、收起、两次确认停止和切换隔离，锁定 Windows 作业专项验证真实 PowerShell 的输出和停止。GPUI 前台的弹层及完整键鼠流程仍待验收。[后台作业验证](../progress/m1.md#m12m13--原版后台作业列表)

D-06.40 · `dsh-client-ui-schedule@0.2.2-rc.5` 在 GPUI 主窗口承载标题栏入口、左栏活跃标记和删除反馈。锁定包 Worker 验证菜单锚点、任务数量、切换及删除后的刷新。Windows Host 和无界面 Chrome 专项验证目录通知、删除归属和现有任务详情侧栏跳转。[自动化任务验证](../progress/m1.md#m12m13--原版自动化任务入口)

D-06.38 至 D-06.40 的三个菜单共用 GPUI 弹层、焦点及请求回执管理。锁定包回归覆盖 Escape 焦点恢复、工作区级目录更新、会话切换隔离及活动作业输出续读。[通用宿主复验](../progress/m1.md#m12m13--共用弹层回执与-worker-测试工具)

D-06.41 · `dsh-client-ui-schedule@0.2.2-rc.5` 在 GPUI 主窗口显示回合末尾的原版任务创建卡片及左栏会话悬停任务。已验证实时与历史投影一致、目录更新、悬停会话归属及卡片导航回执。Windows 前台验证长任务名在正文列内折行，并由创建卡片打开关联的任务详情。[自动化任务卡片与悬停验证](../progress/m1.md#m12m13--原包任务卡点击和设置入口焦点复验) · [悬停布局自动化回归](../progress/m1.md#m12--左栏任务悬停窗口回归)

D-06.42 · `dsh-client-ui-conversation@0.2.2-rc.5` 的欢迎区鱼形动效使用锁定原包提供的 SVG 路径关键帧与 CSS 轻摆参数，由 GPUI 绘制。Worker 验证悬停、系统动画偏好与会话切换，Windows 锁定版专项验证静止、上摆和下摆的栅格化差异。[鱼形动效验证](../progress/m1.md#m12m13--原版欢迎区鱼形悬停动效)

D-06.43 · `dsh-client-ui-brand-official@0.2.2-rc.5` 的 `conversation.hero.frame` 在 GPUI 欢迎区挂载原包 Canvas。[像素鲸验证](../progress/m1.md#m12m13--原版欢迎区像素鲸)

D-06.44 · `dsh-client-ui-sidebar-right@0.2.2-rc.5` 的 `conversation.session.header.corner` 在 GPUI 标题栏直渲原包右侧栏入口。[右侧栏入口验证](../progress/m1.md#m12m13--原版标题栏右侧栏入口)

D-06.45 · `dsh-client-ui-context-menu@0.2.2-rc.5` 在 GPUI 会话标题栏直渲更多操作，`dsh-session-log-export@0.2.2-rc.5` 提供导出和反馈菜单贡献。[标题栏更多操作验证](../progress/m1.md#m12m13--原版会话标题栏更多操作)

D-06.46 · `dsh-client-ui-settings-general@0.2.2-rc.5` 的 `sidebar.settings` 在 GPUI 左栏底部承载设置入口。底部使用原版账号栏尺寸与默认用户图标，设置面板关闭后恢复入口焦点。[设置入口焦点复验](../progress/m1.md#m12m13--原包任务卡点击和设置入口焦点复验)

D-06.47 · `dsh-client-ui-workflow-run@0.2.2-rc.5` 的 `conversation.chat.node` 在 GPUI 消息区显示原包工作流运行卡片。Windows 前台验证历史成员状态及展开。[工作流卡片验证](../progress/m1.md#m12m13--原包工作流运行卡片直渲)

D-06.48 · `dsh-client-ui-conversation@0.2.2-rc.5` 的 `conversation.session.header` 在 GPUI 主窗口渲染当前会话标题，与已有会话重命名表单联动。[会话标题验证](../progress/m1.md#m12m13--原包会话标题直渲)

D-06.49 · `dsh-client-ui-plan@0.2.2-rc.5` 的回合末尾卡片及计划文档在 GPUI 消息区直渲。[已提交计划验证](../progress/m1.md#m12m13--原包已提交计划直渲)

D-06.50 · `dsh-client-ui-agent-team@0.2.2-rc.5` 的模型菜单团队开关以及停用确认在 GPUI 主窗口直渲。[团队协作开关验证](../progress/m1.md#m12m13--原包团队协作开关直渲)

D-06.51 · `dsh-client-ui-sidebar@0.2.2-rc.5` 的 Windows 左栏展开、折叠与折叠态新建会话入口在 GPUI 主窗口直渲。[左栏折叠验证](../progress/m1.md#m12m13--原包左栏展开与折叠)

D-06.52 · `dsh-client-ui-chat@0.2.2-rc.5` 的通用命令结果和手动压缩卡片在 GPUI 消息区直渲，`dsh-client-ui-agent-team@0.2.2-rc.5` 提供 `/team` 的专用结果卡。[命令卡片验证](../progress/m1.md#m12m13--原包命令结果与手动压缩)

D-06.53 · `dsh-client-ui-skill@0.2.2-rc.5` 的 `skill` 专用工具卡在 GPUI 消息区直渲。[技能卡片验证](../progress/m1.md#m12m13--原包技能调用卡直渲)

D-06.54 · `dsh-client-ui-skill@0.2.2-rc.5` 的斜杠技能来源及用户消息内技能引用在 GPUI 主窗口直渲。[技能补全与引用验证](../progress/m1.md#m12m13--原包技能补全与消息引用)

D-06.55 · `dsh-client-ui-chat@0.2.2-rc.5` 的全窗额度提醒在 GPUI 主窗口直渲。[额度提醒验证](../progress/m1.md#m12m13--原包全窗额度提醒)

D-06.56 · `dsh-client-ui-sidebar@0.2.2-rc.5` 和 `dsh-client-ui-entry-customization@0.2.2-rc.5` 的左侧栏「更多」在 GPUI 主窗口直渲。任务入口的固定状态沿用原包内存存储。浏览插件交给现有插件管理入口。创建插件使用锁定版原包提供的模板，在当前工作区准备 `cordis` 草稿。当前未发送且预设兼容的空白会话复用已有草稿并追加模板。[侧栏更多验证](../progress/m1.md#m12m13--原包左侧栏更多)

D-06.57 · `dsh-client-ui-chat@0.2.2-rc.5` 的实时运行状态在 GPUI 消息列表尾部直渲。[运行状态验证](../progress/m1.md#m12m13--原包聊天运行状态)

D-06.58 · `dsh-client-ui-chat@0.2.2-rc.5` 的「回到底部」在 GPUI 消息区直渲。[回到底部验证](../progress/m1.md#m12m13--原包回到底部)

D-06.59 · `dsh-client-ui-chat@0.2.2-rc.5` 的新回合待提交回显在 GPUI 消息区直渲。[待提交回显验证](../progress/m1.md#m12m13--原包新回合待提交回显)

D-06.60 · `dsh-client-ui-chat@0.2.2-rc.5` 的插入消息回显在 GPUI 消息区直渲。[插入消息回显验证](../progress/m1.md#m12m13--原包插入消息回显)

D-06.61 · `dsh-client-ui-chat@0.2.2-rc.5` 注册的 Markdown 代码块语言组件在 GPUI 消息区直渲。[代码块验证](../progress/m1.md#m12m13--原包聊天代码块)

D-06.62 · `dsh-client-ui-goal@0.2.2-rc.5` 的 `/goal` 输入回显在 GPUI 消息区直渲。[目标命令回显验证](../progress/m1.md#m12m13--原包目标命令回显)

D-06.63 · `dsh-client-ui-cordis@0.2.2-rc.5` 的定义、运行、停止和移除工具卡在 GPUI 消息区直渲。[Cordis 卡片验证](../progress/m1.md#m12m13--原包-cordis-工具卡)

D-06.64 · 同一原包的 Cordis 管理入口及清单在 GPUI 展开的左侧栏直渲。[Cordis 管理面板验证](../progress/m1.md#m12--原包-cordis-管理面板)

D-06.65 · `dsh-cordis-client-runner@0.2.2-rc.5` 驱动当前会话内的显式 Client 启动，原包 `tool.view.cordis` 在运行卡中直渲支持的业务控件。[Cordis Client 验证](../progress/m1.md#m12--原包-cordis-client-运行卡)

D-06.66 · 同一原包的 Cordis 面板批准及 `tool.view.cordis` 业务控件复用锁定 Host 的模型请求结算和 `host.call`。[Cordis 批准与 Host 调用验证](../progress/m1.md#m12--cordis-批准与-host-调用)

D-06.67 · `cordis-plugin-timer@1.2.0` 和 `dsh-client-ui-theme@0.2.2-rc.5` 向 GPUI 消息区的 Cordis 业务控件提供原包定时器和主题层。[Cordis 定时器与主题验证](../progress/m1.md#m12--cordis-定时器与主题服务)

D-06.68 · `dsh-client-ui-theme@0.2.2-rc.5` 响应同一会话中的 GPUI 浅色、深色切换，保留 Cordis 业务控件及在途 Host 请求。[配色切换验证](../progress/m1.md#m12--cordis-配色切换)

D-06.69 · `dsh-client-ui-cordis@0.2.2-rc.5` 的原版运行卡子插槽向 Cordis Client 提供 `slots.inject`、按会话注入的组件参数及运行中的注册切换。[业务插槽验证](../progress/m1.md#m12--cordis-业务插槽注册)

D-06.70 · 原版 Cordis 运行卡的业务控件通过 `useSessionStatus` 读取当前会话的运行和待处理交互状态。[会话状态验证](../progress/m1.md#m12--cordis-业务控件会话状态)

D-06.71 · 原版 Cordis 运行卡的业务控件通过 `useSession` 读取 GPUI 主会话的会话快照与首轮状态。[会话快照验证](../progress/m1.md#m12--cordis-业务控件会话快照)

D-06.72 · 原版 Cordis 运行卡的业务控件通过 `useProjection` 读取锁定 Host 的当前会话投影。[会话投影验证](../progress/m1.md#m12--cordis-业务控件会话投影)

D-06.73 · 输入栏的原包选择器通过共享锚点定位，在窗口边缘修正位置，并保留选择器的键盘焦点。[定位与焦点验证](../progress/m1.md#m12--原版输入选择器定位与焦点)

D-06.74 · Cordis 业务控件的原版主题服务读写现有 `ui-theme` 设置。GPUI 更新外观和正文尺寸时保留当前业务控件与在途请求。[主题设置验证](../progress/m1.md#m12--cordis-原版主题设置写入) · [主窗口布局与回执验证](../progress/m1.md#m12--cordis-主题设置主窗口验收)

D-06.75 · 标题区的原包目录弹层使用各自的 GPUI 滚动区，原包移动焦点时让目标可见。[目录弹层验证](../progress/m1.md#m12--标题栏目录的焦点与滚动)

D-06.76 · `done`。GPUI 主窗口直渲原包快捷键速查，支持查阅、搜索和应用级快捷键派发。[验收记录](../progress/m1.md#m12--左栏底部与只读快捷键速查)

D-06.77 · `done`。Cordis 运行卡的业务文本框通过 GPUI 原生输入和原包 Client 接收编辑。[窗口验证](../progress/m1.md#m12--cordis-业务文本框窗口验收) · [组合输入](../progress/m1.md#m12--cordis-文本框组合输入)

D-06.78 · `done`。锁定版 `dsh-client-ui-goal` 和 `dsh-client-ui-attachment`（均为 `0.2.2-rc.5`）原包在 ReactDOM 和 GPUI 上使用同一组业务数据。[首批验证](../progress/m1.md#m12--通用宿主与原版自动对照)覆盖浅深色、布局与动作。其他原包仍按各自证据验收。

D-06.79 · 锁定版 `dsh-client-ui-{input-trigger,permission-presets,sidebar,skill,jobs}@0.2.2-rc.5` 新增六个浅深色对照场景。[分区验证](../progress/m1.md#m12--输入菜单左栏消息卡和弹层对照)覆盖选项、入口、详情及焦点恢复。

D-06.80 · 锁定版 `dsh-client-ui-{settings-general,plugin-manager,workspace}@0.2.2-rc.5` 的[设置、插件管理与会话列表对照](../progress/m1.md#m12--设置插件管理与会话列表对照)覆盖分类、工具栏与会话行，完整页面迁移另行验收。

D-06.81 · `done`。锁定版 `dsh-client-ui-{model-selection,approval,user-questions,conversation}@0.2.2-rc.5` 增加五个场景。[P0 收尾验证](../progress/m1.md#m12--p0-通用-css-与多尺寸回归)覆盖 16 个场景、两种尺寸与浅深色。

D-06.82 · `done`。锁定版输入栏、审批、提问、反馈、后台作业共用 Client 上下文。[P1 注册与回归](../progress/m1.md#m12--p1-插件注册与-slot-回归)列出原包与验证命令。

D-06.83 · `done`。`dsh-cordis-client-runner@0.2.2-rc.5` 与桌面原包复用作用域 Slot 和服务依赖判断。[P1 注册与回归](../progress/m1.md#m12--p1-插件注册与-slot-回归)覆盖动态挂载与卸载。专用渲染清理见 D-06.84。

D-06.84 · `done`。锁定版 `dsh-client-ui-{sidebar,workspace,schedule}@0.2.2-rc.5` 共用分区、显隐和文本布局。[P1 收尾验证](../progress/m1.md#m12--p1-通用分区与行显隐)包括原包悬停对照、隐藏窗口任务预览和左栏解码。

D-06.31 · `dsh-client-ui-trajectory@0.2.2-rc.5` 在 GPUI 对话区的直渲试验。M1 允许使用现有 CEF 入口验收轨迹。[轨迹接入记录](../progress/m1.md#m12m13--原版会话轨迹直渲)

M1-v0 的 IPC 复验补充如下。锁定包中不声明 `dsh.client` 且具有 Host 行为的 166 个组合入口按源码分为可直接运行 48、共用代理 70、需要专门适配 48。源码分类与实际运行验收分别记录。[逐项源码盘点](../progress/evidence/m1.1/windows-locked-host-source-audit.txt) · [多路复用实测](../progress/evidence/m1.2/windows-ipc-multiplex.json)

| 入口 | M1-v0 传输路径 | 本次兼容复验 |
| --- | --- | --- |
| `dsh-session-title` 与 `dsh-tool-web` 的 HTML 转换 | 同一 ToolWorker、协议 2、分别调度 | 锁定包同时执行标题探针和 HTML 转换。PID 相同，标题仍要求活 Session。 |
| `dsh-llm-pi-ai`、`dsh-llm-deepseek-account` | 模型 Worker、协议 2。目录查询和模型流各自推进 | 锁定 pi-ai 用内存 SSE 验证目录在模型回执挂起期间完成，以及全部 80 段有序送达。账号适配器既有验收状态沿用下表。 |
| Shell、MCP、Skills、Office、Team 与其他适配器 | 经过 ToolWorker 的路径使用协议 2，同域的可变状态和分页保持顺序。独立的官方兼容 Host 继续使用原接口 | 合成回归覆盖并发路由、反向回调、分页、Unicode 分块、取消和停机。原包业务和 GPUI 交互沿用下表证据。 |
| 专用原包 JSONL 持久化 | 协议 1，逐请求耐久提交 | 本地回调及 Core 检查点回归继续核对提交次序。 |

| Desktop 功能 · 版本 `0.2.2-rc.5` | Host | Client | 证据 |
| --- | --- | --- | --- |
| `@deepseek-ai/dsh-plugin-manager`、`@deepseek-ai/dsh-client-ui-plugin-manager` | `经适配运行`。原包使用 DSHR 专用持久 profile。已验证清单、热启停、无效安装规格、从本机 npm registry 安装、更新、失败回退和卸载。重启后核对包清单、模块和 Host 状态。 | `经适配运行`。GPUI「插件」在文件树和终端共用的 Kurogane 浏览器内打开原版管理页。启停和配置使用原包管理机制及同一份持久化 profile。 | [同窗插件管理](../progress/evidence/m1.3/windows-kurogane-shared-profile.json) · [安装与回退](../progress/evidence/m1.1/windows-desktop-plugin-discovery-and-upgrade.json) |
| `@deepseek-ai/dsh-client-ui-settings-plugins`、`@deepseek-ai/dsh-client-ui-settings-plugin-inventory` | `经适配运行`。沿用原包的内置插件目录和预设范围。 | `经适配运行`。同窗内置插件的搜索、卡片与展开详情采用 DSH 主题插件及原版样式，原包负责搜索、预设范围切换和展开交互。 | [设置页原版主题](../progress/m1.md#m12--设置页回退至-dsh-主题) |
| `@deepseek-ai/dsh-permission-presets`、`@deepseek-ai/dsh-client-ui-permission-presets` | `经适配运行`。只读、工作区内修改和完全访问（`danger-full-access`）由 Rust 写入当前会话。覆盖事件序号、无权限或过期会话拒绝和禁用后不再写入。通用设置保存新会话的默认权限，覆盖重启和重置。动态 `auto` 预设仍待原生运行能力。 | `经适配运行`。原包输入区显示同一会话权限并收取实时投影，前后端支持热启停及重启恢复。GPUI 对不支持的默认值（如 `auto`）显示提示并使用只读。 | [权限窗口](../progress/evidence/m1.1/desktop-permission-bridge-window.json) · [热启停实测](../progress/evidence/m1.1/desktop-installed-host-tests.json) · [默认权限](../progress/m1.md#m12m13--默认权限与原生输入键) |
| `@deepseek-ai/dsh-experimental-plugin-market-bundle` | `部分可用`。随包原版可热启停，索引源保存和重启恢复已验证。原包从本机自定义索引搜索，报告无效格式，提供安装规格与更新状态。 | `部分可用`。启用时原版发现页 Client 进入启动图，禁用后移除。已通过原版请求验证从发现结果到安装与已安装状态。逐项窗口交互及详情内容仍待验收。 | [随包热切换](../progress/evidence/m1.1/desktop-installed-host-tests.json) · [发现和安装](../progress/evidence/m1.1/windows-desktop-plugin-discovery-and-upgrade.json) |
| `@deepseek-ai/dsh-client-ui-model-selection` | `部分可用`。Rust 接收当前会话的原版选型请求，提交提供方、模型和推理档位的 v4 事件并推送原版投影。两种入口保存同一个桌面默认模型，已记录会话继续使用各自的设置。 | `部分可用`。原版输入区和 `/model` 弹层与主窗口同步。GPUI 保留原生 Flash 和 Pro，并显示原版账号和已配置 pi-ai 模型目录。重启后新会话继承已保存默认。原版模型菜单的团队开关和停用确认作用于同一父会话。 | [原版命令](../progress/evidence/m1.2/windows-official-model-command.json) · [新会话继承](../progress/evidence/m1.2/windows-desktop-default-model.json) · [模型提供方](../progress/evidence/m1.2/windows-desktop-compat-model-providers.json) · [原版团队任务板](../progress/evidence/m1.3/windows-desktop-agent-teams.json) |
| `@deepseek-ai/dsh-client-ui-settings-models`、`@deepseek-ai/dsh-credentials-local`、`@deepseek-ai/dsh-llm-deepseek-api-key` | `部分可用`。原包写入 DSHR 专用 profile 及凭据文件。Rust 会话请求按已保存凭据、桌面进程环境、桌面 profile 的 `.env`、专用 DSH home 的 `.env` 顺序查找密钥。原包和 Rust 使用随包启动器的 `.env` 解析规则。端点按已保存配置、进程环境、专用 DSH home 的 `.env`、公有端点顺序解析。桌面 profile 按原包规则拒绝从 `.env` 设置端点。 | `部分可用`。GPUI 侧栏「设置」从空会话直接打开通用分类，用户可切到原版模型页。内嵌页面跳过 Web Client 的预览提示和自动凭据引导。原版凭据描述报告已保存、profile 或 DSH home 来源，保持脱敏。模型配置高级项待验收。 | [Windows 设置实测](../progress/evidence/m1.2/windows-model-settings.json) · [环境回退实测](../progress/evidence/m1.2/windows-desktop-model-environment.json) · [首次打开设置](../progress/m1.md#m12--首次打开设置) |
| `@deepseek-ai/dsh-deepseek-account`、`@deepseek-ai/dsh-llm-deepseek-account`、`@deepseek-ai/dsh-llm-pi-ai` | `部分可用`。Rust 会话透传给锁定版模型适配器，复用 DSHR profile 的设置、凭据以及账号服务的来源限制。Windows 回环覆盖合成账号授权、配置的 OpenAI Completions 路由、移除授权后拒绝请求、同会话切换提供方和持续生成。 | `部分可用`。从原版设置添加 pi-ai 提供方，在原版窗口与 GPUI 均按提供方和模型选择。覆盖未知模型拒绝与账号未登录时隐藏账号模型。真实浏览器登录、其他协议、附件和辅助任务的发布验收继续进行。 | [Windows 提供方和会话实测](../progress/evidence/m1.2/windows-desktop-compat-model-providers.json) |
| `@deepseek-ai/dsh-mcp-manager`、`@deepseek-ai/dsh-mcp-client`、`@deepseek-ai/dsh-mcp-resources` | `部分可用`。根会话按有效预设读取原包工具目录和服务指令。标准模式及委托子会话直接派发，PTC 在 `run_code` 内提供原包工具和资源绑定。Host 管理连接、重连和禁用，并按原包的模型能力和批次校验存储图片。 | `部分可用`。原版设置写入 DSHR 专用 profile。文本、资源和图片进入同一会话的工具记录。已验证标准与 PTC 子会话续接、Streamable HTTP 的 JSON 与事件流，以及凭据模板和轮换。可见窗口继续验收。 | [原包 MCP 管理](../progress/evidence/m1.3/windows-desktop-mcp-manager.json) · [PTC 与资源](../progress/evidence/m1.3/windows-desktop-mcp-ptc.json) · [工具图片](../progress/evidence/m1.3/windows-desktop-mcp-images.json) · [子会话与 Streamable HTTP](../progress/evidence/m1.3/windows-desktop-mcp-delegated-http.json) · [HTTP 事件流与凭据](../progress/evidence/m1.3/windows-desktop-mcp-http-credentials.json) |
| `@deepseek-ai/dsh-client-ui-theme`、`@deepseek-ai/dsh-client-ui-settings-general` | `部分可用`。原包管理 `ui-theme` 外观与会话字号，通知 GPUI 更新并支持重启恢复。 | `部分可用`。内嵌设置的浅色、深色、跟随系统及字号由 DSH 主题插件管理，设置壳和各分类加载原版样式。原生代码块、终端、自定义字体及其余通用项分别验收。 | [Windows 外观实测](../progress/evidence/m1.2/windows-desktop-appearance.json) · [设置页原版主题](../progress/m1.md#m12--设置页回退至-dsh-主题) |
| `@deepseek-ai/dsh-client-ui-conversation` | `部分可用`。原包保存 `ui-conversation.busyEnter` 并通知 GPUI。Rust Core 支持下一回合排队、当前回合下一步插入和停止后保留队列。繁忙时在执行边界提交，队列操作在写入后确认。 | `部分可用`。已核对默认模式按键、排队条及消息顺序。原包设置可反转按键，回归覆盖保存和恢复。Windows 原版输入框及队列已验证发送、排队、停止、编辑、删除和插入下一步。GPUI 直渲原包输入栏、上下文占用、任务清单和队列。Windows 开发版验证了从加号选择文件、提交两行中文及查看上下文详情。尚未写入的排队消息显示为待发送。已写入的条目可移除或插入下一步，纯文本条目也可编辑。编辑等待写入确认后关闭，失败时提示原因。Microsoft 拼音候选和草稿引用装饰继续验收。 | [Windows 忙碌输入](../progress/evidence/m1.2/windows-desktop-busy-input.json) · [原版输入框与同会话停止](../progress/evidence/m1.2/windows-desktop-compat-turn.json) · [原版队列操作](../progress/evidence/m1.2/windows-desktop-compat-queue.json) · [队列确认与布局](../progress/evidence/m1.2/windows-queue-confirmation.json) · [GPUI 原版队列实测](../progress/m1.md#m12m13--原版任务清单与待发送队列) · [GPUI 原包输入栏与上下文占用](../progress/m1.md#m12m13--原版输入栏和上下文占用) |
| `@deepseek-ai/dsh-client-file-upload`、`@deepseek-ai/dsh-client-ui-attachment`、`@deepseek-ai/dsh-attachment-local` | `部分可用`。原版窗口沿用原包上传路由，GPUI 按需使用锁定版附件执行器。两侧共用图片规范化、普通文件存储与 Rust v4 会话。Flash 图片请求按 R-21 投影，图片需缩放或转码时调用锁定 Desktop 内的原包。 | `部分可用`。两个窗口均提供选择文件和草稿反馈，可发送仅含附件的消息并在同一会话显示缩略图、文件卡片及正文。Windows 已实测原生多选、粘贴图片、草稿切换、失败重试与移除。GPUI 输入区使用原包附件 Slot，已实测同窗 PNG 预览、横向滚动和从 Windows 文件资源管理器拖入普通文件。[目标栏与附件栏实测](../progress/m1.md#m12m13--原版目标栏与附件栏) | [Windows 图片](../progress/evidence/m1.2/windows-desktop-compat-image.json) · [Windows 普通文件](../progress/evidence/m1.2/windows-desktop-compat-file.json) · [GPUI 原生附件](../progress/evidence/m1.2/windows-native-composer-attachments.json) · [Windows 系统拖放复验](../progress/m1.md#windows-系统拖放复验) |
| `@deepseek-ai/dsh-session-title`、`@deepseek-ai/dsh-session-title-first-prompt-llm`、`@deepseek-ai/dsh-client-ui-workspace` | `部分可用`。Rust 从首条有效人类文本提交临时标题。锁定版默认首条提示词提供方使用应用内已配置的 DeepSeek API 路由，并发生成标题。辅助请求审计先于派发入库，结果可在主回合结束后更新。手动改名使待提交的自动结果失效。显式禁用模型标题提供方时沿用临时标题。 | `部分可用`。GPUI、原版控制订阅和重开快照按同一日志接收标题。 | [重命名证据](../progress/evidence/m1.2/windows-desktop-session-title.json) · [自动标题回退](../progress/evidence/m1.2/windows-desktop-fallback-title.json) · [原包模型标题](../progress/evidence/m1.2/windows-desktop-model-title.json) |
| `@deepseek-ai/dsh-experimental-session-titles-bundle`、`@deepseek-ai/dsh-session-title-all-prompts-llm` | `部分可用`。启用随包 Bundle 后使用原版全提示词提供方。新有效人类输入启动更新并取消更早的任务。原包用已提交的人类输入和现有模型标题生成结果。Rust 核对消息序号、输入、模型路线和最新标题。禁用后拒绝该提供方的迟到提交。 | `部分可用`。原版管理接口控制同一 profile 的 Bundle 状态。标题沿用 DSHR 侧栏、原版投影和手动改名规则。 | [全提示词标题 Bundle](../progress/evidence/m1.2/windows-desktop-all-prompts-title.json) |
| `@deepseek-ai/dsh-workspace`、`@deepseek-ai/dsh-api-workspace-controller`、`@deepseek-ai/dsh-client-ui-workspace` | `部分可用`。原版的置顶和归档接口通过 DSHR 桌面更新选定会话的列表状态。原版 Workspace 订阅使用同一初始状态及后续更新。归档取消置顶并保留历史。进行中的回合、子智能体或后台作业需要确认，兼容接口返回各类实际活动。 | `部分可用`。GPUI 提供置顶、归档和取消归档，侧栏按置顶顺序展示会话并提供归档列表。原版窗口沿用原版菜单、归档确认和恢复交互。归档当前会话后 GPUI 回到原工作区的空白输入。保留发起归档的兼容窗口交付回执和撤销，拒绝该窗口的后续会话写入。 | [Windows 会话列表状态](../progress/evidence/m1.2/windows-desktop-workspace-state.json) · [归档会话视图切换](../progress/evidence/m1.2/windows-archive-session-navigation.json) · [归档前的活动与确认](../progress/evidence/m1.2/windows-archive-background-jobs.json) |
| `@deepseek-ai/dsh-jobs` | `部分可用`。归档活动查询和停止复用本会话的原包作业注册表，覆盖运行中和正在停止的作业。归档先提交再请求停止，保留原包的结算原因和事件。 | 原生归档确认列出作业，兼容窗口接收官方 Workspace 协议的作业活动。GPUI 消息区通过锁定版聊天 Client 的 `input-message` 投影和 `turn-trigger`、`context` Slot 显示已提交的后台作业通知。 | [Windows 归档后台作业](../progress/evidence/m1.2/windows-archive-background-jobs.json) · [后台作业通知直渲](../progress/m1.md#m12m13--原版后台作业通知) |
| `@deepseek-ai/dsh-api-session-controller`、`@deepseek-ai/dsh-client-ui-workspace` 的会话分叉 | `经适配运行`。GPUI 与原版 `session/fork` 从 Rust 已提交的源日志在同一工作区创建独立的普通会话。默认复制到最近一个已结束回合的前缀及紧随其后的独立事件。原版可指定精确事件位置，在分支补上相同的工具结果与回合结束记录。 | `部分可用`。GPUI 会话操作区和 Ctrl+Alt+F 入口创建分支。原版菜单使用随包命令，结果进入 GPUI 列表。同一兼容窗口可读分支历史和重命名，激活时切换到分支绑定的窗口。源回合正在运行时，桌面等其结束后再切换。 | [Windows 分叉验证](../progress/evidence/m1.2/windows-desktop-session-fork.json) |
| `@deepseek-ai/dsh-client-ui-workspace`、`@deepseek-ai/dsh-client-ui-session` 的运行中导航 | `经适配运行`。选中会话变化时，旧回合按原工作区和会话继续执行。事件、审阅交互和输入队列保留在所属会话。结算后再选中会话时读取已提交日志。 | `经适配运行`。Windows 开发版已实测并行切换、后台结算、恢复计划审阅和审批、普通提问与限时续答草稿、队列编辑，以及切回停止和失败后继续生成。会话行将状态点、可截断标题和状态文字独立布置。 | [Windows 直渲会话切换实机](../progress/m1.md#m12--运行中会话切换实机回归) · [Windows 普通回合切换](../progress/evidence/m1.2/windows-live-session-navigation.json) · [会话行和限时提问切换](../progress/evidence/m1.2/windows-timed-question-navigation.json) · [计划审阅及队列源码和回归](../progress/evidence/m1.2/windows-plan-queue-navigation.json) |
| `@deepseek-ai/dsh-client-ui-workspace`、`@deepseek-ai/dsh-session-query-sqlite` 的会话搜索 | `经适配运行`。锁定版 SQLite 插件以只读接口查询 DSHR 已提交日志中的当前用户和助手消息。运行时从官方 Desktop 装载，清空 PATH 后仍可使用。 | `部分可用`。GPUI 左栏直渲原包搜索框和结果。Ctrl+K 聚焦搜索框，跨工作区的正文片段来自同一份 SQLite 索引，点击结果打开相应会话。左右栏导航沿用已保存的工作区，列表与搜索共享三种归档筛选。Windows 开发版实测正文结果跳转与重启恢复归档筛选。 | [GPUI 原包左栏](../progress/m1.md#m12m13--原版工作区和会话左栏) · [归档筛选与状态](../progress/evidence/m1.2/windows-sidebar-archive-filter.json) |
| `@deepseek-ai/dsh-llm-retry`、`@deepseek-ai/dsh-client-ui-chat`、`@deepseek-ai/dsh-client-ui-conversation`、`@deepseek-ai/dsh-api-session-controller` 的模型重试与回合失败 | `部分可用`。Rust Core 的原生 Messages 路径提交 `llm/retry`、`llm/retry-started` 和回合结束事件。停止退避等待时取消后续请求，最终失败保留在会话中。手动继续沿用原包的空 `retry` 消息和请求回执。 | `部分可用`。GPUI 直渲锁定版的 `model-retry` 和 `turn-error`。按重试链更新同一卡片，由原包显示倒计时、次数、可展开的延迟与原因。最终失败独立显示在所属回合，重开从日志恢复。空闲根会话具备继续资格且输入框为空时，GPUI 与原版输入栏显示「继续生成」。 | [原包卡片回归](../progress/m1.md#m12m13--原版模型重试与回合失败) · [Windows 模型重试与失败](../progress/evidence/m1.2/windows-model-retry-activity.json) · [Windows 双窗口继续生成](../progress/evidence/m1.2/windows-desktop-continue-generation.json) |
| `@deepseek-ai/dsh-message-feedback`、`@deepseek-ai/dsh-command-feedback`、`@deepseek-ai/dsh-client-ui-message-feedback` | `经适配运行`。原包校验回复、分类、详情及评分版本。Rust 在所选会话提交评分、撤回和会话备注，运行中的根会话沿用其写入检查点。带正文的 `/feedback` 复用原版命令及回执。 | `部分可用`。GPUI 在结束回合的最终回复提供原包评分入口。空的 `/feedback` 和回复评分都在 GPUI 主窗口直渲原包表单。评分状态从已提交历史恢复。 | [Windows 回复反馈](../progress/evidence/m1.3/windows-desktop-message-feedback.json) · [会话级反馈与 GPUI 入口](../progress/evidence/m1.3/windows-desktop-session-feedback.json) · [原包表单直渲](../progress/m1.md#m12m13--原版反馈表单直渲) |
| `@deepseek-ai/dsh-host-open-in-app`、`@deepseek-ai/dsh-client-ui-open-in-app` | `经适配运行`。使用原包发现应用、校验目录与分发启动。GPUI 通过现有兼容 Host 的本地鉴权调用，禁用 Host 插件时隐藏入口。 | `部分可用`。GPUI 标题栏和会话行菜单直渲原包按钮、应用名册与图标。标题栏、Ctrl+Alt+O 和会话行菜单使用所属会话的工作区根目录。Windows 开发版实测通过标题栏打开当前工作区、通过左栏打开另一工作区及保存显式选择。文件树目录菜单沿用既有兼容入口，安装版主窗口继续验收。 | [GPUI 在应用中打开](../progress/m1.md#m12m13--原版在应用中打开) · [Windows 应用名册与启动校验](../progress/evidence/m1.3/windows-desktop-open-in-app.json) |
| `@deepseek-ai/dsh-session-stats`、`@deepseek-ai/dsh-token-meter` 的用量投影、`@deepseek-ai/dsh-client-ui-chat` 的统计条 | `经适配运行`。Rust 按提交顺序累计整会话的轮步、模型用时、工具用时、首 token 和输出速度。完成、失败和取消的已结束步骤参与计数，只有已装配消息贡献模型用时。Token 用量按请求尝试累计，每次重试按原版边界区分。兼容窗口保留原包投影。 | `部分可用`。GPUI 直渲原包会话活动、累计 Token 用量和单轮回复用量，跟随 `performanceUsage` 的详细或精简设置。重开按完整日志恢复，压缩标记不重置统计。原包输入栏已在 Windows 开发版显示容量百分比和分项详情。安装版继续验收。 | [GPUI 原包实测](../progress/m1.md#m12m13--原版会话统计和回复用量) · [Windows 会话统计与原包投影](../progress/evidence/m1.3/windows-desktop-session-statistics.json) · [GPUI 原包输入栏与上下文占用](../progress/m1.md#m12m13--原版输入栏和上下文占用) |
| `@deepseek-ai/dsh-session-turn-outline`、`@deepseek-ai/dsh-client-ui-chat` 的轮次导航 | `经适配运行`。在同一已提交日志中用 `turn/start` 的序号标记轮次，预览使用首条人类输入和已结束轮次的最终文本回复。上下文压缩保留日志中的原始对话，模型请求仍沿用压缩后的上下文。 | `部分可用`。GPUI 会话区直渲原包轮次标记、问答预览、当前轮次和运行中提示，点击定位到 Rust 消息列表。回到底部沿用宿主操作。预览最大宽度为 300 逻辑像素，随窗口收窄，问题限制一行、回复限制三行。兼容窗口沿用原版目录及旧页的加载。 | [原包轮次导航实测](../progress/m1.md#m12m13--原版轮次导航) · [压缩后历史回归](../progress/evidence/m1.3/windows-desktop-turn-navigation.json) · [0.1.76 千轮窗口](../progress/evidence/m1.4/windows-msi-preview-0.1.76.json) |
| `@deepseek-ai/dsh-goal`、`@deepseek-ai/dsh-goal-round-driver`、`@deepseek-ai/dsh-tool-goal`、`@deepseek-ai/dsh-client-ui-goal`、`@deepseek-ai/dsh-command-goal` | `部分可用`。当前会话的 `goals/*` 操作、`/goal` 与模型工具共用 Rust 写入锁。变更验证目标 ID 和修订号，写入 v4 事件后确认。创建或恢复可启动目标轮次，轮限阻塞，暂停保留用户队列。模型工具与命令按锁定原版的实际注册作用域提供，目标激活只保存在当前进程。 | `部分可用`。GPUI 输入区直渲原包目标 Slot，窗口内编辑、暂停、恢复和清除当前目标。GPUI 和原版输入框支持 `/goal`、创建、编辑、暂停、恢复与清除。命令受理后，运行和结果事件与目标变更、附件入队在一次会话写入中提交。创建或编辑附带的文件和图片按提交顺序进入用户队列，先于下一轮目标执行。当前 GPUI 开发构建已实测在目标栏内编辑、通过 Enter 保存并显示新正文。[目标栏与附件栏实测](../progress/m1.md#m12m13--原版目标栏与附件栏) | [Windows 目标卡片](../progress/evidence/m1.2/windows-desktop-goal-card.json) · [Windows 目标命令](../progress/evidence/m1.2/windows-desktop-goal-command.json) |
| `@deepseek-ai/dsh-client-ui-commands`、`@deepseek-ai/dsh-command-compact`、`@deepseek-ai/dsh-compaction-basic` | `部分可用`。兼容 Host 按当前预设的实际注册公开 `/compact`。原版入口与 GPUI 在同一 Rust 会话调用手动压缩，使用该预设的压缩策略和桌面模型配置。无可压缩历史时直接成功，有参数或附件时记录命令错误。普通回合运行时，写入者在执行边界记录忙碌结果。成功压缩通过 `commandId` 和摘要序号关联 v4 检查点，保留最近用户输入。 | `部分可用`。GPUI 提供 `/` 菜单的文件、目标和压缩项，以及 `/目标` 和 `/压缩` 的输入别名。原版窗口沿用随包菜单和命令结果。GPUI 安装版的鼠标、键盘和视觉对照，以及其他菜单贡献继续验收。 | [Windows 手动压缩](../progress/evidence/m1.2/windows-desktop-compact-command.json) |
| `@deepseek-ai/dsh-plan-mode`、`@deepseek-ai/dsh-client-ui-plan`、`@deepseek-ai/dsh-client-ui-user-questions` 的计划审阅 | `部分可用`。按有效预设注册公开 `/plan`。空闲时提交 `plan/mode`，普通回合中请求的状态在下一步应用。命令可带文字和附件，`/plan off` 拒绝附件。模式指导使用该预设的原版配置。模型首次进入计划后获得 `exit_plan_mode`，在 PTC 预设中由 `run_code` 的原包 SDK 调用。Rust 确认当前会话的子派发已提交，并用同一子调用 ID 收发审批。批准从下一步退出并移除指导，继续计划将反馈交给模型，关闭审阅结束当前回合并保留模式。 | `部分可用`。GPUI 提供 `/计划`、输入区计划状态和操作，以及可滚动的 Markdown 审阅。兼容窗口通过原版 `user-questions/request` 呈现同一个待审计划。原版侧栏预览、热重载和安装版视觉继续验收。 | [Windows 计划审批](../progress/evidence/m1.2/windows-desktop-plan-mode.json) · [PTC 计划审批](../progress/evidence/m1.2/windows-ptc-plan-review.json) · [原生 Markdown](../progress/evidence/m1.2/windows-native-markdown.json) |
| `@deepseek-ai/dsh-tool-todo` 与会话「任务」 | `部分可用`。根据有效预设读取 `allowParallelInProgress`。标准预设通过 Rust 执行 `todo_write`，PTC 预设用原包 SDK 执行。Rust 核对 PTC 子派发和清单内容后写入同一 v4 会话。清单完整替换，回合结束保留，下一回合开始清空。 | `部分可用`。GPUI 在输入框上方直接渲染原包的可折叠任务清单。已实测 `todos` 投影更新时，同一面板的任务状态点及计数同步变化。安装版窗口交互、定制预设和热启停继续验收。 | [Windows 桌面任务清单](../progress/evidence/m1.2/windows-desktop-todos.json) · [会话投影 SL-32](0002-session-log.md) · [GPUI 原版任务清单实测](../progress/m1.md#m12m13--原版任务清单与待发送队列) |
| `@deepseek-ai/dsh-tool-ask-user`、`@deepseek-ai/dsh-user-questions`、`@deepseek-ai/dsh-client-ui-user-questions` 的提问 | `部分可用`。标准和 PTC 使用按有效预设加载的原包定义和执行器。Rust 核对会话、工具调用和问题内容，接收一批选择、自定义文字与跳过项。随包默认阻塞等待。显式定时模式允许客户端通过原版 `userQuestions/attachWait` 接管当前提问的计时，最后一个客户端释放后由 Core 按原截止时间结算。晚到答复以 `user-question-reply` 写入同一会话的收件队列并交给模型。 | `部分可用`。GPUI 在输入区提供单选、多选、自定义文字、倒计时和「慢慢回答」。原生草稿按会话、调用和问题内容保存，超时后可续答。兼容窗口接收原版 `user-questions/request`，通过 `userQuestions/answer` 回传晚到答复。具有调用 ID 的兼容窗口草稿沿用原版格式，在新窗口读取同一会话的未提交答复。安装版 WebView 交互和视觉继续验收。 | [Windows 桌面提问](../progress/evidence/m1.2/windows-desktop-questions.json) · [倒计时和原生草稿](../progress/evidence/m1.2/windows-desktop-question-clock.json) · [兼容窗口草稿](../progress/evidence/m1.2/windows-compat-question-drafts.json) |
| `@deepseek-ai/dsh-tool-web`、`@deepseek-ai/dsh-web`、`@deepseek-ai/dsh-web-fetch-http`、`@deepseek-ai/dsh-web-search-deepseek`、`@deepseek-ai/dsh-web-deepseek-api` 和 `@deepseek-ai/dsh-client-ui-tool` 的网页工具 | `部分可用`。标准模式直接调用，PTC 通过 `run_code` SDK 调用。按预设和 Web 设置装配原包的 HTTP、Messages Search、Search API 和 Fetch API。Search API 与 Fetch API 分别按各自的端点和凭据设置授权；采用模型的 API Key 时由原包解析模型的服务端点。Messages Search 请求在发送前核对查询并提交同一会话，凭据缺失时按原包就绪规则处理。账号令牌、配置内明文密钥及外部提供方继续验收。 | `部分可用`。Web 提供方原版设置写入后，下一轮按新设置执行。GPUI 用根调用参数和成功结果元数据生成可展开的网页卡。网页读取显示地址、HTTP 状态及截断提示，搜索结果显示摘要、来源、日期及截断提示。旧记录、子调用和失败结果沿用通用详情。安装版窗口的链接与展开操作继续验收。 | [Windows 网页读取](../progress/evidence/m1.2/windows-desktop-web-fetch.json) · [Windows Messages 搜索](../progress/evidence/m1.2/windows-desktop-web-search.json) · [Windows Search API 和 Fetch API](../progress/evidence/m1.2/windows-desktop-web-api.json) · [网页卡回放](../progress/evidence/m1.2/windows-desktop-web-cards.json) |
| `@deepseek-ai/dsh-api-workspace-files`、`@deepseek-ai/dsh-client-ui-sidebar-files`、`@deepseek-ai/dsh-client-ui-sidebar-documentpreview` | `部分可用`。由 Rust 直接读取所选工作区，限制目录穿越与重解析点。 | `部分可用`。GPUI 目录浏览、当前目录筛选和文件预览。全局查找尚未对齐。 [现行验证](../progress/m1.md#m1-rt-03-产品移除旧宿主)。原包 UI 记录仅作历史对照。 | [同窗文件入口启停](../progress/evidence/m1.3/windows-kurogane-shared-profile.json) · [Windows 原版文件树](../progress/evidence/m1.2/windows-original-workspace-files.json) · [原版文件预览链接](../progress/evidence/m1.2/windows-desktop-file-preview-links.json) · [安装版原包文件插件](../progress/evidence/m1.4/windows-installed-workspace-plugin-0.1.68.json) |
| `@deepseek-ai/dsh-office-kit` 和原版 Office 文档预览 | `经适配运行`。原包通过当前兼容会话定位文件。Word 和 PowerPoint 用随包 LibreOffice Kit 返回与源文件版本关联的 PDF。Excel 预览读取同一文件服务返回的工作簿。 | `部分可用`。Windows 隔离浏览器验证原版文件树打开 DOCX、会话文件链接打开 PPTX 和 XLSX、PDF 页面和文字显示及工作表切换。WebView2 可见窗口和旧 Office 格式继续验收。 | [原版 Office 预览](../progress/evidence/m1.3/windows-office-document-preview.json) |
| `@deepseek-ai/dsh-tool-present`、`@deepseek-ai/dsh-client-ui-deliverables` 的文件交付 | `部分可用`。标准和 PTC 模式均读取所选预设的启用状态和文件数上限。Rust 按会话工作目录验证整批工作区文件。PTC 通过原版 `tools.present` 派发子调用，由原包产生 `deliverables/presented` 并经 Rust 核验后提交。 | `部分可用`。回复结束后展示交付卡，重开会话从原事件恢复。GPUI 可经同一会话右侧栏打开原版预览。原版卡片通过所属会话和事件坐标取得当前文件。Windows Explorer 和外部打开操作继续验收。 | [标准模式交付回归](../progress/evidence/m1.2/windows-desktop-present-deliverables.json) · [PTC 交付回归](../progress/evidence/m1.2/windows-desktop-ptc-present.json) |
| `@deepseek-ai/dsh-workspace-changes`、`@deepseek-ai/dsh-client-ui-deliverables` 的变更审阅 | `部分可用`。根会话通过原包比较回合前后的工作区。标准文件工具和 PTC 文件子调用在修改前补充快照，已验证 Git 忽略文件和无 Git 工作区。带差异的回合提交 `workspace/changes`，通过 DSHR 数据目录的差异存档恢复。 | `部分可用`。GPUI 直渲原包改动卡片与悬停差异，从所属回合打开原版审阅中的指定文件。已验证逐文件切换、并排与合并视图、换行和原版预览。0.2.2 安装版从 GPUI「审阅工作区变更」打开原版审阅，核对两个文件的实际差异，切换并排和合并视图，打开换行和同栏文件预览。原包「显示文件位置」打开 Windows 资源管理器中的测试目录。外部编辑器启动仍待验证。 | [原版工作区审阅](../progress/evidence/m1.2/windows-desktop-workspace-review.json) · [PTC 工作区审阅](../progress/evidence/m1.2/windows-ptc-workspace-review.json) · [工作区改动卡片直渲](../progress/m1.md#m12m13--原版工作区改动卡片) |
| `@deepseek-ai/dsh-tool-pwsh`、`@deepseek-ai/dsh-pwsh-sandbox`、`@deepseek-ai/dsh-jobs-local` 和 `@deepseek-ai/dsh-tool-jobs` | `部分可用`。标准模式按有效预设声明 PowerShell 和作业工具。PTC 通过原包 `run_code` 的 SDK 使用预设授权的 `pwsh`、`job_list`、`job_output` 和 `job_kill`。Rust 核对子调用和根调用的关联，按子调用记录一次性批准和作业注册。桌面按工作区和 Rust 会话保留原包作业注册表，后续回合可列出、读取或停止同一作业。桌面运行期间按预设处理完成通知。空闲且允许唤起的会话从持久化的通知开启新回合。忙碌、静默模式及达到上限时将通知送入下一模型步骤。用户输入实际进入模型步骤后重置连续唤起上限。结束作业宿主时提交原包清理结果。重新打开会话时，已丢失宿主的未结算作业记录为不可用。 | `部分可用`。GPUI 和兼容窗口的审批可查看同一待批准命令。标准和 PTC 的原生终端卡按已提交结果显示工作目录、命令、输出和非零退出码。卡片可展开、复制命令或查看原始调用。持久 shell、拒绝和溢出预览沿用原始详情。后台完成通知显示可展开的状态更新，重开会话时按日志恢复。 | [标准模式 PowerShell](../progress/evidence/m1.2/windows-desktop-powershell.json) · [标准模式跨回合作业](../progress/evidence/m1.2/windows-standard-cross-turn-jobs.json) · [PTC PowerShell](../progress/evidence/m1.2/windows-ptc-powershell.json) · [PTC 跨回合作业](../progress/evidence/m1.2/windows-ptc-cross-turn-jobs.json) · [空闲作业唤起](../progress/evidence/m1.2/windows-job-completion-wakes.json) · [GPUI 终端卡](../progress/evidence/m1.2/windows-native-terminal-cards.json) |
| `@deepseek-ai/dsh-terminal`、`@deepseek-ai/dsh-terminal-bash` 和 `@deepseek-ai/dsh-tool-pwsh-persistent` 的极简 PowerShell | `部分可用`。极简预设采用原包仅含 `command` 的 `pwsh` 声明。在桌面进程内以工作区和 Rust 会话 ID 为终端所有者，跨回合保留当前目录和环境变量。运行受会话现行沙箱权限约束。变更沙箱模式时，在会话的写入锁内先关闭旧终端，再记录权限变化。取消或超时由原包重置终端，下一次调用使用新的环境。 | `部分可用`。持续 shell 的工具树显示原包输出和重置提示，原始详情可从同一会话日志恢复。 | [极简持久 PowerShell](../progress/evidence/m1.2/windows-minimal-powershell.json) |
| `@deepseek-ai/dsh-api-job-controller` 和 `@deepseek-ai/dsh-client-ui-jobs` | `部分可用`。原包作业控制器从当前工作区及会话的 PowerShell 作业宿主读取列表、从字节偏移观察输出并执行人工停止。观察保留模型的读取位置。浏览器断开可按原包协议恢复，人工停止沿用原包的结算原因及完成通知。实时请求与模型工具调用同时运行。 | `部分可用`。会话插件窗口加载原版会话头部作业入口。原版 Remote 已验证实时列表、输出观察和人工停止。原版浏览器界面已验证展开输出、两步停止确认和已结束记录。 | [Windows 会话作业面板](../progress/evidence/m1.3/windows-session-job-panel.json) |
| `@deepseek-ai/dsh-api-terminal-controller`、`@deepseek-ai/dsh-client-ui-sidebar-terminal` | `部分可用`。Core 校验后经共享执行器调用原包，按会话隔离终端。 | `部分可用`。GPUI 通过 Core 调用原包控制器，验证 cmd 输入、输出、重开和关闭。富文本与滚动历史待对齐。 [现行验证](../progress/m1.md#m1-rt-03-产品移除旧宿主)。原包 UI 记录仅作历史对照。 | [Windows 原版终端](../progress/evidence/m1.2/windows-original-session-terminal.json) · [Windows Kurogane 右栏](../progress/evidence/m1.2/windows-kurogane-sidebar.json) |

`D-02` 的 Windows 插件管理和会话右栏在同一个 Kurogane 浏览器及原包 Host 内切换。管理页通过原包管理器和配置编辑器写入持久化 Desktop profile，并通过原包生命周期把变更应用到当前 Host。重启从同一份 profile 载入设置。终端控制器自身的启停和配置更新遵循原包生命周期。管理页切换、会话切换与无关插件更新须保留正在运行的 Shell。

`D-01` 的 Windows MSI 以 `dshr.exe --profile desktop` 作为开始菜单目标。升级保留已有安装目录和用户数据并移除旧桌面可执行文件。首次打开插件管理或会话右栏时加载 CEF，收起或切换时复用同一浏览器。CEF 子进程使用同一可执行文件的内部入口。[Windows Release 安装与回归](../progress/evidence/m1.4/windows-unified-launcher.json)
| `@deepseek-ai/dsh-session-persistence-jsonl`、`@deepseek-ai/dsh-attachment-local` 的官方 Desktop 会话副本 | `部分可用`。锁定原包生成的 v4 压缩日志、子代理关系及两种附件可导入独立的 DSHR 数据目录，续聊用 Rust 写入副本。已核对源文件哈希和源日志事件。 | `部分可用`。GPUI 明确选择一个会话后打开副本，原版窗口沿用同一会话 ID、工作区、历史和附件。已验证原版窗口发起新回合及 GPUI 重启恢复。 | [Windows 会话导入](../progress/evidence/m1.2/windows-official-session-import.json) |
| `@deepseek-ai/dsh-session-log-export` 的会话导出 | `经适配运行`。原包请求会话日志、子会话树与附件。Rust 将已提交记录同步到当前会话的兼容 Host，导出在一次请求内使用固定读视图。原包生成 Markdown 和流式 ZIP。 | `部分可用`。原版和 GPUI 会话菜单提供复制 Markdown 和下载日志。两侧 `/export` 使用同一插件命令回执，Rust 校验并记入会话。原生传输已验证持有写锁期间读取 Markdown 和拒绝命令。可见窗口、系统剪贴板和保存对话框继续验收。 | [原包会话导出](../progress/evidence/m1.3/windows-session-export.json) · [原生会话导出](../progress/evidence/m1.3/windows-native-session-export.json) |
| `@deepseek-ai/dsh-skill`、`@deepseek-ai/dsh-skill-filesystem`、`@deepseek-ai/dsh-skill-office`、`@deepseek-ai/dsh-tool-skill`、`@deepseek-ai/dsh-client-ui-skill` | `部分可用`。标准和 PTC 按有效预设挂载工作区和 DSHR 配置目录中的技能及随包提供方。Rust 在模型步骤前保存原包生成的目录和显式技能上下文。PTC 通过已提交子调用读取模型可用技能，返回原包结构化结果。 | `部分可用`。GPUI 直渲原包技能工具卡、斜杠技能候选和消息内技能引用。目录按会话和用户调用权限过滤。已确认的引用通过会话授权读取说明并打开原包浮窗。实际窗口交互与 Office 实际文件工作流继续验收。 | [原包技能目录与调用](../progress/evidence/m1.3/windows-session-skills.json) · [技能卡片直渲](../progress/m1.md#m12m13--原包技能调用卡直渲) · [技能补全与引用](../progress/m1.md#m12m13--原包技能补全与消息引用) |
| `@deepseek-ai/dsh-tool-workspace-dependencies` | `经适配运行`。锁定版 Desktop 默认配置启用时，标准模式提供原包模型工具，PTC 提供原包程序绑定。原包安装并查询 DSHR 数据目录里的随包 Python、Node.js、pnpm 和库。已用返回的 Python 读写 DOCX、XLSX 和 PPTX。 | 按有效预设向模型提供安装后的路径。 | [随包 Office 运行时](../progress/evidence/m1.3/windows-workspace-dependencies.json) |
| `@deepseek-ai/dsh-tool-office` | `部分可用`。标准和 PTC 模式接入原包 `office_render`、`office_convert` 和 `office_recalculate`。成功加载技能后的下一步骤更新工具声明。PTC 通过 `run_code` 中的原版 SDK 调用，Rust 核对已提交子调用及其渲染附件。桌面共用原版 Office Kit 输出存储，按委托树根会话持有临时文件。同树后续回合可按已提交结果复用文件。 | 已验证 Word 转 PDF、工作簿重算、图片回到模型、PTC 通过一次性 PowerShell 授权保存成品，以及父子会话复用原版引擎的转换产物。GPUI 工具行显示输入路径与转换格式，路径打开原版输入预览，结果正文显示文本。可见窗口交互继续验收。 | [标准模式 Office 模型工具](../progress/evidence/m1.3/windows-standard-office-tools.json) · [PTC Office 模型工具](../progress/evidence/m1.3/windows-ptc-office-tools.json) · [Office 输出归属与生命周期](../progress/evidence/m1.3/windows-office-output-lifetime.json) · [委托会话输出验证](../progress/evidence/m1.3/windows-delegated-office-outputs.json) |
| `@deepseek-ai/dsh-subagent`、`@deepseek-ai/dsh-client-ui-subagent` | `部分可用`。兼容 Host 同步当前工作区和会话树的子日志，用原版投影和地址校验。既有可续接子代理由 Rust 持有子日志的写入锁，消息在提交后返回回执。恢复沿父链校验目录、工作区、深度和权限，使用支持的 DeepSeek API Key 路由和已保存的工具限制。 | `部分可用`。原生会话标题栏通往同一父会话的原版递归目录，显示运行与完成状态。原版目录支持在主区或右侧栏打开子会话，原生启动工具卡可直达右侧栏。一次性子代理保留只读记录。锁定安装版接口已覆盖可续接子代理的发送、附件、排队、生成增量、停止及兼容 Host 重开。0.2.2 安装版从 GPUI 的启动工具卡打开已有可续接子会话，原版侧栏能读出旧历史。实际发送约 30 秒后返回 subagent/delivery-unavailable，草稿恢复，目标子会话、同级和根会话均无续接事件。相同测试历史和脚本在独立 Core 诊断中可完成。安装版续接及独立预设、其他模型提供方继续验收。 | [Windows 原版子代理历史](../progress/evidence/m1.2/windows-original-subagent-history.json) · [已提交消息更新](../progress/evidence/m1.2/windows-original-subagent-live.json) · [续接及停止](../progress/evidence/m1.2/windows-original-subagent-control.json) · [原生入口与原版子会话侧栏](../progress/evidence/m1.2/windows-native-subagent-sidebar.json) · [原版递归目录与活动状态](../progress/evidence/m1.2/windows-original-subagent-catalog.json) |
| `@deepseek-ai/dsh-tool-subagent`、`@deepseek-ai/dsh-subagent-spawn-in-process`、`@deepseek-ai/dsh-subagent-fork-in-process` | `部分可用`。Rust 读取原版 Host 的全局和预设作用域工具注册。标准回合和 PTC 程序均可启动可续接 spawn 和 fork，fork 继承已结算日志。`standard` 与 `ptc` 按注册范围提供 `list_subagent_models` 和 spawn 的模型选择参数。新根会话在首次模型请求前写入启用的原版授权，按第一条持久事件恢复并传给子会话。缺少授权事件时，显式选择限于父模型路由。显式选择时省略推理档位使用所选模型默认值。已接入 DeepSeek API Key 路由及深度 0 或 1。 | `部分可用`。原版插件管理提供热切换。原版 Subagent 设置决定新会话的授权，既有会话使用已保存状态。原版面板可用选定路由续接子会话。其他提供方、远端动态目录、完整预设组合及深层委托继续验收。 | [委托及原版目录](../progress/evidence/m1.2/windows-native-subagent-delegation.json) · [预设内模型选择](../progress/evidence/m1.2/windows-subagent-model-selection.json) |
| `@deepseek-ai/dsh-tool-subagent-control` | `部分可用`。原版插件注册后，标准会话直接提供 `list_agents`、`wait_agent` 和 `send_message`，PTC 通过 `run_code` 提供原包形状的结构化绑定。`interrupt_agent` 由原版配置启用。活动委托树中的 Rust 子代理可向父级或同级发信。控制范围为同一工作区和会话树，消息持久化后才确认。等待只观察下一步输入。根运行器退出后的续接、外部执行提供方及深层后代完成通知继续验收。 | `部分可用`。原版管理开关决定工具是否注册。原版面板发起的子回合可接收原生父会话的发信和停止。 | [Windows 原生子代理控制](../progress/evidence/m1.2/windows-native-subagent-controls.json) · [PTC 子代理控制](../progress/evidence/m1.3/windows-ptc-subagent-control.json) · [双向委托消息](../progress/evidence/m1.3/windows-desktop-subagent-tree-relay.json) |
| `@deepseek-ai/dsh-agent-team`、`@deepseek-ai/dsh-tool-agent-team`、`@deepseek-ai/dsh-client-ui-agent-team` | `部分可用`。标准和 PTC 的根会话与活动直接子智能体共用原包任务板。原包按发起调用的真实成员核验权限和修订，Rust 只在所属根会话提交变更。停用后移除工具和指令，保留任务板。 | `部分可用`。兼容窗口的原版模型菜单呈现开关与停用确认，原版目录和任务板显示同一父会话的已提交任务。没有直接子智能体时，原生标题栏提供任务板入口。GPUI 窗口逐屏验收继续进行。 | [根会话和原版界面](../progress/evidence/m1.3/windows-desktop-agent-teams.json) · [成员共享任务板](../progress/evidence/m1.3/windows-desktop-team-members.json) |
| `@deepseek-ai/dsh-agent-preset`、`@deepseek-ai/dsh-agent-preset-registry`、`@deepseek-ai/dsh-client-ui-agent-preset` | `部分可用`。空白会话可重复选择可用预设，相同选择返回已保存预设并省略新事件。Rust 在持有首轮写入锁时解析已保存预设，尚未选择的新会话继承原版默认并在首个请求前记录。已开始的会话恢复 v4 创建头和最后一次 `agent-preset/selected`。已开始且没有预设记录的存量会话按当前默认预设装配回合工具，保持选择锁定，不追写预设事件。原版作用域限制 Rust 已接入的文件、委托与控制工具。桌面回合仅在实际注册和服务依赖满足时纳入对应的 Core 文件工具。图片读取还须启用 readImage 并提供附件服务，目录工具须注册且依赖工作目录服务。沿用 Core 的工作区路径、模型能力与子会话授权检查。 | `部分可用`。GPUI 打开空白会话时自动读取原版名册，在工作区选择旁提供模式控件。开启兼容窗口可在同一个空白会话沿用原版选择器。选择更新双方投影，首轮开始后标题显示只读标签。原版默认设置适用于之后未选模式的会话。同窗设置的预设卡片、默认标记和说明对话框跟随原生主题。完整预设组合和安装版视觉对照继续验收。 | [记录预设](../progress/evidence/m1.2/windows-recorded-agent-preset.json) · [选择、默认与锁定](../progress/evidence/m1.2/windows-new-agent-preset.json) · [预设样式实测](../progress/m1.md#m12--内置插件与-agent-预设样式) |
| `@deepseek-ai/dsh-api-session-controller`、`@deepseek-ai/dsh-client-ui-chat`、`@deepseek-ai/dsh-client-ui-trajectory` | `部分可用`。被选会话的已提交 v4 日志持续跟随 Rust。原版控制器对同一读取点分页并恢复投影。`session/prompt`、`session/updateQueue` 和 `session/cancel` 使用当前 GPUI 会话的执行器和停止信号。启用 `session/follow` 的 `assistantStream` 后接收实时正文、推理和工具参数片段，重连基线包含仍在生成的前缀。生成流的结算引用已提交的会话事件。 | `部分可用`。原版对话和轨迹页可留在当前会话并接收原生回合，已核对轨迹搜索、发起回合、停止、三种队列操作、生成中重开窗口及停止后保留已生成的文字。工具参数的协议重连已通过。0.2.2 安装版从 GPUI 打开原版轨迹，点击时间线从末尾跳到中段，搜索命中第 2 回合，并返回原生会话的最新回合。失败重试与工具参数的界面交互继续验收。GPUI 标题区的「轨迹」入口通过安装版验证同会话搜索、窗口复用及重启。 | [安装版轨迹入口](../progress/evidence/m1.2/windows-desktop-trajectory-entry.json) · [同会话日志与轨迹](../progress/evidence/m1.2/windows-desktop-live-journal.json) · [原版输入框与同会话停止](../progress/evidence/m1.2/windows-desktop-compat-turn.json) · [原版队列操作](../progress/evidence/m1.2/windows-desktop-compat-queue.json) · [原版实时生成](../progress/evidence/m1.2/windows-desktop-compat-assistant-stream.json) · [实时工具参数](../progress/evidence/m1.2/windows-live-tool-arguments.json) |
| `@deepseek-ai/dsh-client-ui-chat`、`@deepseek-ai/dsh-client-ui-tool` 的原生对话活动 | `部分可用`。交互回合转发模型的工具名和参数片段。生成中的调用由尝试、块位置和调用 ID 标识。原版兼容窗口通过 `assistantStream` 订阅 `tool-call-delta` 及工具 `block-end`，重连恢复仍在生成的前缀。助手消息提交后替换预览，失败或取消时清除未提交的调用。顶层工具按回合、步骤和调用 ID 配对。嵌套工具通过 `tool/ptc-dispatch-start`、`tool/ptc-dispatch` 与当前步骤的根派发关联。重开历史沿用提交序号和父子 ID 恢复嵌套关系。 | `部分可用`。虚拟对话列表可展开推理、实时工具参数、结果及附件。推理默认折叠，并过滤上游签名前缀。工具状态从生成参数更新至等待派发、运行及结算，预览转为同一调用时保留展开状态。子调用按原日志顺序缩进，每张卡片可独立展开。步骤结束时，未收到结算的子调用显示结果未知。助手正文、展开的推理和计划审阅支持 Markdown 标题、强调、列表、引用、表格和可复制的代码块。代码块默认换行，工具栏可切换横向滚动。代码着色在后台调用锁定版前端的原版语言语法，根据当前浅色或深色主题应用原版配色。未知语言、加载失败或超过 32 KiB 的代码保留纯文本。`diff` 和 `patch` 代码块使用原版文件头和补丁块解析器显示新增、删除、上下文与元数据。按文件路径推断语言，分别着色修改前和修改后的片段。32 KiB 以上至 256 KiB 的补丁仍分行显示，超过 256 KiB 则保留纯文本。复制原始补丁并支持换行切换。`$…$`、`$$…$$` 和 `math` 围栏使用锁定版 KaTeX 输出 MathML，由 GPUI 排版行内公式、分式、根式、脚标、求和上下限及矩阵。流式 `math` 围栏、解析失败或不支持的结构显示原始 TeX。HTTP(S) 链接由用户点击打开，原始 HTML 显示为文本，Markdown 图片沿用原版路径和 HTTP(S) 解析。工作区内的图片通过已验证的文件句柄读取，HTTP(S) 请求不携带会话 Cookie 或引用页。GPUI 支持打开图片预览，加载失败时显示替代文本。本地 Markdown 链接以及成功的 `read`、`write` 和 `edit` 工具路径可打开同一会话的原版文件预览。文件变更卡展示已提交的增删行，支持查看全部差异、复制及打开原始调用详情。随包专用工具卡片的其余交互、图表及安装版显示继续验收。 GPUI 使用原包逐步工作过程显示实时状态和结束摘要，原有工具卡从同组展开。 | [Windows 原生对话活动](../progress/evidence/m1.2/windows-native-transcript-activity.json) · [原生 Markdown](../progress/evidence/m1.2/windows-native-markdown.json) · [原版语法着色](../progress/evidence/m1.2/windows-native-code-highlighting.json) · [原版差异代码块](../progress/evidence/m1.2/windows-native-unified-diff-fences.json) · [原版公式验证](../progress/evidence/m1.2/windows-native-markdown-formulas.json) · [Markdown 图片验证](../progress/evidence/m1.2/windows-native-markdown-images.json) · [实时工具参数](../progress/evidence/m1.2/windows-live-tool-arguments.json) · [嵌套工具树](../progress/evidence/m1.2/windows-nested-tool-tree.json) · [原版文件预览链接](../progress/evidence/m1.2/windows-desktop-file-preview-links.json) · [文件变更卡回归](../progress/evidence/m1.2/windows-desktop-file-change-cards.json) · [真实模型提交和工作区切换](../progress/m1.md#m12--真实模型提交与工作区切换) · [原包逐步过程实测](../progress/m1.md#m12m13--原版逐步工作过程) |
| `@deepseek-ai/dsh-tool-executor-ptc`、`@deepseek-ai/dsh-ptc-runtime-node` 的桌面 PTC 预设 | `部分可用`。Rust 按所选预设的有效执行器向模型发布唯一直接工具 `run_code`。借锁定 Desktop 的 Node 运行时加载原包，以会话的只读或工作区写入模式运行逐次程序。程序内的 `read`、`write`、`edit`、`glob`、`grep` 按预设与桌面授权的交集注册，由 Rust 校验权限并在同一会话提交。搜索使用原包的参数和结构化返回契约，Rust 核对固定参数、约束工作区路径并运行随包 ripgrep。完整捕获分块交回原包，供程序消费和会话结果投影。子派发和结果每批提交后立即发布。直接调用子工具按未知工具处理。 | `部分可用`。原生预设识别与回合执行已用官方包实测，嵌套活动沿用同一工具树。已验证程序内计划审批和下一步模式切换。其他 SDK 绑定、持续进程模式和安装版窗口流程继续验收。 | [Windows PTC 预设](../progress/evidence/m1.2/windows-native-ptc-preset.json) · [PTC 搜索](../progress/evidence/m1.2/windows-ptc-search.json) · [PTC 计划审批](../progress/evidence/m1.2/windows-ptc-plan-review.json) |
| `@deepseek-ai/dsh-user-approval`、`@deepseek-ai/dsh-client-ui-approval`、`@deepseek-ai/dsh-api-gateway` | `部分可用`。Rust 控制会话的审批策略、工具调用和 v4 审计。原版网关向当前会话发送 `approval/request`，接受当前连接对待审批项的一次决定。GPUI 决定或停止后撤回待审批项。 | `部分可用`。原版审批卡与 GPUI 可批准一次或拒绝同一个请求。原版窗口可在运行中打开、关闭和重开。已验证 Windows 文件写入的允许、拒绝和停止。作业唤醒的会话在侧栏显示待审批，切回后两端可查看同一请求。其他需要审批的工具和策略待逐项验收。 | [双窗口工具审批](../progress/evidence/m1.2/windows-desktop-compat-approval.json) · [后台会话审批](../progress/evidence/m1.2/windows-offscreen-job-approval.json) |
| `@deepseek-ai/dsh-schedule`、`@deepseek-ai/dsh-client-ui-schedule`、`@deepseek-ai/dsh-tool-schedule` | `部分可用`。原包持有任务表、计时、目标 ID 预留及回执。Rust 解析已保存的根会话，按原包预留 ID 创建根会话并持久化消息。运行中的回合在检查点接纳，空闲时启动后续回合。标准和 PTC 调用有效预设里的原包创建、列表、查看、编辑工具。 | `部分可用`。GPUI 侧栏打开原版管理页，原版会话显示创建卡片。规则详情和投递记录可跨工作区打开 GPUI 的同一会话。原版对话式创建填入 GPUI 草稿，归档确认后由原包停止活动任务。原版管理页已验证手动新建、编辑、冲突复核、暂停、恢复及删除。单次计时和带次数上限的每分钟重复计时已验证关闭管理页与桌面重启后的投递。其他重复预设及跨时区边界继续验收。 | [Windows 自动化任务投递](../progress/evidence/m1.3/windows-desktop-schedule-delivery.json) · [管理页与宿主生命周期](../progress/evidence/m1.3/windows-desktop-schedule-lifecycle.json) · [新建目标和重试](../progress/evidence/m1.3/windows-desktop-schedule-session-creation.json) · [原版关联会话导航](../progress/evidence/m1.3/windows-desktop-schedule-navigation.json) · [原包模型工具](../progress/evidence/m1.3/windows-desktop-schedule-model-tools.json) · [对话式创建与归档](../progress/evidence/m1.3/windows-desktop-schedule-draft-and-archive.json) · [编辑及重复投递](../progress/evidence/m1.3/windows-desktop-schedule-recurring-edit.json) |
| `@deepseek-ai/dsh-client-ui-secret-mask` | `经适配运行`。原包插件管理器保存启停，GPUI 在打开独立 profile 和收到插件变更通知时读取同一条配置。 | `经适配运行`。GPUI 按原版识别已发送用户消息里的结构化凭据，默认遮盖，逐项提供眼睛按钮。原生窗口已验证键盘顺向和反向移动焦点、显示和重新遮盖。兼容窗口使用原版控件。`0.1.71` 安装版通过实时停用、重开恢复、重新启用和原始消息保护验证。 | [Windows 凭据显示对照](../progress/evidence/m1.3/windows-desktop-credential-display.json) · [启停与安装版验证](../progress/evidence/m1.3/windows-desktop-credential-display-lifecycle.json) · [键盘焦点与逐项显示](../progress/evidence/m1.3/windows-desktop-credential-keyboard.json) |
| `@deepseek-ai/dsh-client-ui-reference`、`@deepseek-ai/dsh-client-ui-input-trigger`、`@deepseek-ai/dsh-file-reference-local`、`@deepseek-ai/dsh-session-reference` | `部分可用`。Rust 和兼容 Host 共用本地会话候选的排序。原包远程接口为绑定会话读取 Rust 会话目录，并在当前工作目录运行原包文件搜索。候选接口保留原版认证和参数校验。模型调用前用原包解析链接、读取 Rust 会话可见快照、裁剪和生成引用上下文。v4 保存可读用户消息及同一步的快照。已验证拒绝错误会话、自引用、来源缺失和数量超限。 | `部分可用`。GPUI 支持文件候选键盘导航、目录展开和面包屑。「子智能体」及「对话」候选接入同一菜单。选中的引用使用原包 React 标签在 GPUI 输入区整体显示，方向键跨越整个引用，退格或 Delete 可整项删除。切回会话恢复未发送的引用。原版兼容窗口已验证跨工作区会话选择、目录展开、文件选择、发送及原包启停。子智能体的真实窗口选择和原生界面启停继续验收。 | [Windows 文件引用](../progress/evidence/m1.3/windows-desktop-file-references.json) · [Windows 会话引用](../progress/evidence/m1.3/windows-desktop-session-references.json) · [Windows 草稿引用](../progress/evidence/m1.3/windows-desktop-composer-references.json) · [原版输入框引用](../progress/evidence/m1.3/windows-desktop-original-references.json) · [GPUI 原包草稿引用实测](../progress/m1.md#m12m13--原版草稿引用标签) |
| `@deepseek-ai/dsh-message-quotes` | `部分可用`。同会话兼容窗口沿用原包选择动作和草稿控件。Rust 按普通用户文本接纳原包生成的显式 Markdown 引文。 | `部分可用`。原版窗口可拖选、引用、移除和发送。GPUI 在已发送消息及重开历史中显示字面引文，并沿用原包配置的启停状态。 | [Windows 消息文本引用](../progress/evidence/m1.3/windows-desktop-message-quotes.json) |
| `@deepseek-ai/dsh-client-ui-chat` 的消息操作 | `经适配运行`。按已提交的用户消息和助手文本块提供复制内容。按目标回复所属的 `turn/end` 序号分叉。 | `部分可用`。GPUI 在用户消息和回合最终回复下提供复制，完成后显示勾号。从旧回复创建分支会在同一工作区打开该分支。 | [Windows 消息复制和分支](../progress/evidence/m1.2/windows-desktop-message-actions.json) |

### D-06 原版 React Client 直渲 GPUI

优先使用锁定版随包 Client 的原始发布包及 React 组件。宿主在现有 GPUI 主窗口中承载 Slot 子树并回传输入，沿用当前 Desktop profile、会话身份及 Host 接口。内置原生渲染路径的验收要求为 CEF 模块、浏览器和相关子进程数均为零。第三方 Web 界面沿用 D-02 的按需同窗浏览器。

首项端到端验收使用真实 Rust 工具审批请求。原包 Client 在当前会话输入区渲染，并将确认或拒绝回传给同一请求。覆盖键盘、IME、拒绝、取消、切换会话与停用。随后逐项对照命令、引用、模型、权限、计划审阅和提问的原版状态、交互及日志结果。记录样式、焦点和原生输入验证。[P-0007](../proposal/0007-original-react-in-gpui.md)

`D-06.1` 在主窗口的输入区挂载锁定版 `dsh-client-ui-input-trigger`、`dsh-client-ui-commands` 和 `dsh-client-ui-reference` 的原版 `conversation.input.overlay`。客户端按同一 Desktop profile 的启用状态装配，使用当前会话和生效预设的命令列表，以及当前工作目录和可访问会话的引用候选。原版组件负责候选排序、键盘高亮、目录下钻和选中结果。宿主将 UTF-16 草稿范围、光标和修订传入原版控制器，并在写回前校验会话和草稿。附件选择和导出对话框使用桌面已有系统入口。验证覆盖命令提交、文件路径含空格、切换会话后的迟到输入、组合文本、插件启停，以及 CEF 模块和子进程采样。[Windows 接入记录](../progress/m1.md#m12m13--原版命令和引用直渲-gpui)

`D-06.2` 输入栏挂载原版 `conversation.input.model` 和 `conversation.input.permission`。同一 Client 使用当前 Desktop profile 的目录读写模型、推理档位和权限投影，`/model` 与 `/permission` 共用对应目录和会话身份。宿主在 GPUI 中布局弹层、提供搜索输入和焦点，并在会话切换后撤下旧弹层、拒收旧界面动作。Rust 权限 Host 公布 `read-only` 和 `workspace-write` 两种可提交预设。验收覆盖目录、选中投影、会话隔离、运行中的锁定状态和无 CEF 渲染。[Windows 接入记录](../progress/m1.md#m12m13--原版模型和权限选择直渲-gpui)

`D-06.3` 在当前会话的 `conversation.composer` 挂载原版待处理交互，有计划审阅时优先显示该卡片。计划原版 `conversation.plan-review.actions` 可在同窗展开原版全文预览。原包提供同意执行、要求修改、提问导航、多选、跳过及续答。要求修改关闭审阅并留在计划模式，可在输入栏发送意见。GPUI 提供焦点、滚动、原生答复输入和 Markdown 显示。Rust 按会话、请求和渲染序号校验提交，处理计时和续答回执。验收覆盖跨会话的迟到动作、计时到期、续答草稿、中文输入、实际 Rust 日志和 CEF 采样。

`D-06.4` 宿主统一校验与加载原版发布入口、注册 Slot 和词条，将 React 提交转换成 GPUI 节点，集中映射可支持的 CSS、主题令牌、SVG 和原生输入事件。业务适配为 Slot 提供会话投影、动作和回执。主窗口为各 Slot 提供焦点和弹层位置。渲染序号过期时宿主丢弃旧事件，业务提交继续校验会话和请求。附件缩略图与同窗预览由 GPUI 按当前草稿的图片标识读取本地对象。实际横向滚动范围和位置回传给 React。Windows 文件拖放传入会话范围内的临时标识，Rust 以系统交付的原始路径执行附件接纳。目标编辑、暂停、恢复和清除复用 Rust 目标操作及修订号校验。

`D-06.4` 的标题栏弹层适配接收原包的触发器、锚点与尺寸，按槽位和会话生成独立挂载标识，统一投影主题样式和焦点目标。Escape 和 Tab 优先按当前焦点选择弹层，菜单内部动作仍由原包处理。宿主按视图分配请求编号并用同一回执格式结算。会话级请求和作业订阅随选择切换清理，全局自动化任务目录和已经受理的删除在同一视图中继续结算，更换视图后丢弃旧回执。

`D-06.5` 任务清单读取当前会话 `todos` 投影，保持原包折叠和计数行为。队列读取 `inbox` 的用户 `next-turn` 条目及本地提交中的临时条目。待确认条目的操作按钮禁用。只可编辑已入队的纯文本消息，编辑、删除与插入当前回合由 Rust 校验并确认。原包在保存成功时退出编辑，在保存失败时保留文本并报告错误。会话切换使旧 React 渲染序号和旧回执失效。

`D-06.6` GPUI 的虚拟消息列表按需挂载原版 `conversation.chat.node` 的 `tool-call` 条目，使用原版 `tool.call.toolview` 渲染工具详情。Rust 投影提供同次调用的参数、阶段、结果、错误、元数据及子调用树。React 保留已挂载卡片的展开状态，直至离开会话或回收该卡片。宿主提供同窗原始详情、文件预览、复制、滚动和键盘事件。会话切换撤下原树并使旧事件失效。验收覆盖 Windows 上进行中到结果的更新、同次调用的展开保持、结果详情的展开与折叠，以及 CEF 运行时采样。

`D-06.7` 虚拟消息列表按需挂载原版 `conversation.chat.turnTail` 交付卡。Rust 提供当前回合已提交的交付文件、描述及原事件序号和文件位置。卡片按原版规则折叠，点击预览校验文件属于当前卡片并使用现有侧栏入口。计划按钮挂载 `conversation.input.plan`，按当前会话的有效计划状态显示，并将 `/plan off` 及其回执接到 Rust 的计划命令入口。完整的工作区变更审阅和文件预览继续由现有侧栏承载。

`D-06.8` 原包通过 `conversation.hero.agentPreset` 提供新会话选择器，通过 `conversation.session.header.actions` 提供会话锁定后的模式标签。选择器从锁定版 Desktop Host 读取原包目录、默认值和开发工具筛选状态，按当前会话提交选择。Rust 保存预设并以首轮日志锁定，恢复历史时按已记录预设显示标签。会话切换撤下菜单并使旧输入序号失效。验收覆盖可选目录、键盘选择、独立会话、首轮锁定和历史恢复。

`D-06.9` 消息列表的用户正文挂载 `conversation.user.text`，按现有 Desktop profile 注册文件引用、凭据遮盖和引文规则。宿主在 GPUI 中布局普通文字和内联控件，将点击或键盘激活回传原包，并核对文件资源地址的会话身份。启用遮盖时，原包凭据扫描优先于可能覆盖匹配范围的引文或引用标签。React 展开状态绑定到当前会话和消息标识，切换会话、重开或更新相关偏好时按原包规则重新显示。验收覆盖含空格路径、中文和换行、凭据显示与重新遮盖、含凭据的引文及历史恢复。

`D-06.10` GPUI 虚拟列表为回复正文和推理挂载原版 `assistant-step`。展开推理时使用原版 `conversation.chat.reasoning.body` 和内容工厂。Rust 提供逐块内容、流式及停止状态，同一可见块从增量到提交沿用稳定身份。原版控件管理推理摘要和展开。Markdown 原语使用 GPUI 的现有字体、代码块与链接能力，并沿用当前会话的文件预览入口。验收覆盖流式正文、完成后状态、签名隐藏、推理展开、同窗文件链接和历史恢复。

`D-06.11` 已发用户行挂载原版 `conversation.chat.node` 和 `conversation.chat.user.content`。原包根据已保存的附件投影显示普通文件和图片。用户行、模型回复与工具结果中的图片使用原版图片 Slot，本地缩略图和同窗大图由宿主提供。回复末尾挂载原版 `turn-tail` 和评分 Slot，复制通过系统剪贴板，分支和评分沿用已绑定会话的业务入口。Rust 校验操作对应当前消息和可用的分支位置。评分入口使用现有表单及其回执。

`D-06.12` 输入区挂载原版 `conversation.composer.dock` 的活动与用量条目，并沿用当前 Desktop profile 的统计显示模式。Rust 提供当前会话累计投影，并向 `turn-tail` 提供已结束回合的步骤、请求尝试、用量与路由记录。原包决定单轮用量是否可显示及其明细。共享宿主在 GPUI 主窗口定位详情弹层，处理键盘关闭和外部点击。验收覆盖运行中更新、历史恢复、精简模式、详情及会话隔离。上下文占用随原版 `conversation.composer.bar` 另行迁移。

`D-06.13` 消息区以原版 `conversation.chat.node` 的 `turn-process` 显示整轮结束状态和用时。Rust 消息列表按已提交回合绑定成员，原包控件的折叠请求应用到同一轮的全部过程行。进行中展示实时成员。停止、失败和夹有用户输入的过程保持展开。沿用 Desktop profile 中的整轮折叠时间及保留回复设置。验收覆盖跨步推理和工具结果、鼠标与键盘、保留回复及重启。原包聊天视图的逐步骤分组继续接入。

`D-06.14` 原版聊天 Client 的轮次导航从 Rust 已提交的轮次目录读取轮次、事件序号和问答预览。宿主提供可见区域、滚动位置及指针事件。原包决定标记、当前轮、运行中显示和预览内容。Rust 按所选会话和事件序号定位 GPUI 虚拟消息列表。消息区的回到底部沿用现有宿主操作。验收覆盖长会话滚动、预览、定位、尾部跟随和上下文压缩后的历史位置。

`D-06.15` 主窗口挂载原版 `conversation.composer.bar`，将已装配的附件、模型、权限、计划和统计 Slot 放入原版输入栏布局。编辑区的布局和占位词来自原包，GPUI 文本引擎提供草稿、选区、组合输入和候选键盘仲裁。原包发送、停止和继续操作调用当前 Rust 会话。原包加号通过既有指令目录访问系统附件选择。上下文占用读取当前模型的压力和分项投影，详情由通用宿主定位和关闭。草稿引用与引文的原包装饰继续单独接入。

`D-06.16` 原包编辑器从当前会话的结构化引用快照恢复引用节点，其 React 装饰经同一个宿主渲染。GPUI 文本引擎用原子范围为内联节点留位，沿用原有的光标移动、选区、删除和文件预览操作。复制和发送按原始引用序列化。切换草稿后，以引用身份查找当前标签。验收覆盖带空格及 Unicode 的文件名、重复标签、复制、删除、仅引用发送和会话隔离。

`D-06.17` Rust 虚拟列表保留回合、可见回复与用户消息的边界，并把连续的思考、工具调用和重试投影交给原包 `process-groups`。原包组件计算实时状态和结束摘要，并根据现有 `transcriptView` 控制展示。展开后从同一会话和范围内挂载已有推理和工具卡。宿主提供原生滚动、焦点及键鼠事件。整轮折叠沿用 `D-06.13`。验收覆盖工作中状态、由进行中到结算、回复分隔、工具详情、键鼠展开、整轮折叠与重开。

`D-06.18` 左栏挂载原包 `sidebar.workspaces`。Rust 提供已提交会话、草稿占位、所属工作区、状态和置顶归档标记，校验并执行原包提出的导航与写操作。搜索标题与工作区名沿用原包，正文调用现有 SQLite 查询，取消或过期回执按查询身份丢弃。工作区展开和归档筛选使用现有持久化。系统目录选择、重命名和归档确认复用桌面入口。选中项使用选中底色。通用宿主按键盘与鼠标输入区分焦点反馈，键盘焦点描边用于未选中的控件。验收覆盖鼠标切换选中项、跨工作区导航、键盘搜索、正文命中、点开搜索结果、置顶归档及重启恢复。

`D-06.19` 会话标题栏挂载原包目录打开按钮，左栏会话菜单挂载原包注册的 `open-in-app.openWith`。共享宿主支持应用图标和带子项的菜单。Rust 通过已有原包 Host 获取应用名册与图标，只分发已知应用和现有会话工作区的请求，显式选择在启动成功后写回现有偏好。插件停用后隐藏入口。Windows 验收覆盖冷启动、选择恢复、标题栏打开本工作区，以及从左栏打开另一会话的工作区。

`D-06.20` 文件交付卡挂载原包 `deliverables.file.actions`。GPUI 保留交付卡的文件预览入口，把应用名册与启动或定位操作发送到绑定同一会话的原包 Host。Rust 校验交付记录的会话、事件序号与文件索引，并丢弃过期会话的回执。按钮忙碌、失败和重试由原包组件显示。Windows 验收覆盖已保存交付卡、带应用图标的菜单、系统文件定位及原有预览入口。工具与正文链接的文件菜单另行接入。

`D-06.21` 工具卡文件入口、交付文件和正文文件链接共用原包文件菜单。正文链接用 GPUI 文本布局识别点击的字符范围。Rust 将该文件绑定到当前会话，调用原包 Host 核对文件身份与读取权限，系统剪贴板和原生保存对话框承接原包动作。另存为按字节保存原文件，取消保存时不创建副本。Windows 验收覆盖三个入口、复制路径、保存校验及既有侧栏预览。

`D-06.22` 已发用户图片、助手图片、工具结果图片及其同窗大图承载原包图片菜单。Rust 按当前会话和图片所在卡片绑定附件，读取时校验附件摘要。复制时使用 GPUI 的系统图片剪贴板。原包文件菜单的图片复制沿用已鉴权的工作区文件读取。复制将图片解码为 PNG，下载和另存为写入原始字节，取消另存为时不写入文件。图片拖出另行接入。

`D-06.23` GPUI 对用户消息可见文本与已结算的回复 Markdown 进行命中测试，在同一消息文本区域保留跨段选区和高亮。普通换行保留其文本含义，视觉折行不写入引文。原包选择交互在选区旁渲染「引用文本」。Rust 按会话和选区编号接纳操作，在草稿光标处插入原子引文，原包 Lexical 节点提供 React 装饰和移除动作。发送按原版逐行增加 Markdown 引文标记，并以空行分隔相邻普通文本或引文。停用既有插件时停止显示新的选区动作。

`D-06.24` 消息区文件菜单的原包浮窗动作在当前 GPUI 主窗口挂载原包文档预览。Rust 校验动作的会话、文件地址与行号，调用锁定 Host 的 UTF-8 分页接口校验文件位置并读取内容。原包选择预览器，管理页、刷新和错误状态。GPUI 回传滚动范围并把指定行滚入视口。带行号的 Markdown 链接先显示纯文本。长文件跳到目标行附近后按页向后读取。关闭浮窗或切换会话取消该窗口的文件请求。

图片浮窗调用原包 Host 的 `workspaceFiles/readBytes`，使用已验证的文件身份接收完整字节。React 原包负责图片视图、适应宽度、固定比例、平移和右键菜单。宿主提供 GPUI 图片解码、视口与输入事件，按当前会话和浮窗身份分派剪贴板及保存动作。按照用户批准的范围调整，PDF、Word、PowerPoint 和 Excel 格式从消息区原包菜单的侧边栏入口使用现有 Kurogane/CEF。

`D-06.25` GPUI 在图片节点分派指针与拖放事件，由锁定版文件拖放原包准备及启动传输。Rust 将请求与尚有效的左键拖动、会话、已渲染节点和附件摘要或浮窗读取结果绑定。消息图片从附件对象读取原始字节，工作区图片使用浮窗已读取的同一版本。Windows Shell 以 `CF_HDROP` 提供原始文件名和字节，拖放仅允许复制。取消时清除暂存文件，成功后保留短暂读取窗口并自动回收。图像放大至溢出时由原包处理平移手势。Windows 验收包括消息缩图、同窗大图、工作区图片浮窗、资源管理器复制、取消与文件一致性。

`D-06.26` GPUI 传递左栏项目和会话行的原生拖放事件与可见区域几何，原包按目标的上下半区标记插入点。原包按工作区分组、层级或平铺视图判断可排序范围。分组会话仅在本组内排序，置顶和普通会话各在自己的区段内移动，归档会话和空白草稿不能作为拖动源。工作区拖放提交原包的前置工作区请求，会话拖放沿原包的手动顺序计算。原生工作区列表和左栏视图状态以原有 profile 文件持久化，加载旧 profile 使用原有默认值。Escape 取消当前拖放，保存失败恢复已提交的顺序或视图设置。Windows 验收覆盖拖动、折叠行、越组限制和重启恢复。

`D-06.27` 在 GPUI 主窗口内拖动原包文件浮窗的标题区可以移动浮窗，拖动右下角可以调整宽高。宿主将浮窗限制在可用区域内，将正文大小和滚动范围的变化回传原包。浮窗位置和大小随本次打开保留，关闭或切换会话后重新打开时使用默认布局。从显示文档侧栏的前台窗口打开 GPUI 浮窗时，键盘焦点随浮窗转入 GPUI。Windows 验收覆盖标题区移动、右下角缩放、文档操作和关闭。

`D-06.28` 回复评分和不带参数的 `/feedback` 在 GPUI 主窗口挂载原包 `feedback-dialog` Slot。原包管理分类、详情、提交、撤回和版本冲突。宿主承载表单和输入，校验会话身份并调用已鉴权的会话 Host。记录继续保存在当前 Rust 会话，关闭或切换会话时卸载表单和草稿。带正文的 `/feedback` 继续调用原包命令。Windows 验收覆盖中文说明、分类、撤回、重开及 CEF 模块采样。

`D-06.29` 从会话标题栏、左栏或快捷键发起改名时，GPUI 承载原包工作区的改名表单。归档检查发现仍在运行的回合、子智能体、后台作业或自动化任务时，GPUI 承载原包的活动列表和停止确认。宿主将请求绑定至当前会话和弹窗。原包管理输入、确认、取消及失败状态，Rust 沿用现有标题持久化、归档检查和停止活动接口。Windows 验收覆盖中文标题、取消、运行中停止归档、重开及 CEF 模块采样。

`D-06.30` 当归档状态已写入且停止活动的后续操作已结束时，GPUI 将归档结果交给原包 `workspace.row-toast` Slot。原包区分普通归档、停止并归档和后续操作失败，提供撤销、切换筛选和自动消失。宿主用本次提示的序号及会话身份校验操作，通过 Rust 更新归档状态或现有筛选偏好。原包 Toast 的 React 组件同时用于会话反馈提示。

`D-06.31` 试验在 GPUI 对话区挂载原包 `conversation.view` 的 `trajectory` Slot。宿主将已提交的 v4 事件按当前工作区和会话交给原包投影，提供向前分页、输入和滚动几何适配。轨迹打开后，会话标题栏提供「返回对话」。退出动作在会话加载期间也可用，Esc 可从轨迹搜索或内容区返回，并优先交给当前模态和组合输入处理。验收覆盖实际点开、Esc 退出、重新打开及点击返回。M1 的轨迹、PDF 和 Office 预览可使用现有 CEF 路径。

`D-06.32` 消息区挂载锁定版聊天 Client 的 `model-retry` 和 `turn-error` Slot。Rust 依据现有 v4 事件关联每次重试及其结算状态，把当前尝试、延迟和结构化错误交给原包。原包显示倒计时、可展开的重试详情和持续显示的回合错误。宿主保留重试行在当前工作过程内的位置，并为原包折叠控件提供鼠标和键盘事件。验收覆盖等待、开始、取消、连续重试、最终失败、重开及会话隔离。继续生成沿用已绑定会话的输入栏接口。

`D-06.33` 后台作业通知使用锁定版聊天 Client 的 `input-message` 投影及 `turn-trigger`、`context` Slot。宿主提供同一会话的 v4 通知内容、步位置与收件箱领取证据。原包区分唤起回合和普通上下文，管理来源、时间及详情展开。验收覆盖本回合内收到的通知、后台唤起、历史恢复及切换会话后的隔离。

`D-06.34` 消息区使用锁定版 `dsh-client-ui-deliverables` 的 `conversation.chat.turnTail` 显示工作区改动。宿主根据当前会话的 `workspace/changes` 事件接通已有摘要与差异查询，承载原包列表折叠和悬停预览。点击文件时将事件序号、回合和原始文件索引交给现有侧栏审阅入口。验收覆盖单文件、多文件、折叠、悬停延时、选择指定文件和跨会话隔离。

`D-06.35` 输入区使用锁定版 `dsh-client-ui-conversation` 的工作区按钮和 `dsh-client-ui-workspace` 的 `conversation.hero.workspace` 菜单。原版 `dsh-client-ui-directory-picker-native` 通过现有系统目录对话框选择目录。工作区切换使用现有会话导航，在对应会话保留草稿。验收覆盖工作区名称、当前选中项、菜单键盘操作、新增目录、取消和延迟回执的会话隔离。

`D-06.36` GPUI 左栏使用锁定版 `dsh-client-ui-sidebar` 的新会话按钮和面板导航行。插件管理和自动化任务使用各自原包在 `sidebar.panellist` 注册的图标与标签。入口调用已有会话及面板控制，选中态跟随当前面板。验收覆盖键鼠激活、打开及关闭、导航占用期间的禁用态和图标对齐。

`D-06.37` GPUI 空白会话从锁定版 `dsh-client-ui-conversation` 的 `conversation.content` 挂载欢迎区，使用原包的图标、标题和版本标记。进入已开始的会话时隐藏欢迎区。Agent 预设菜单覆盖标题时保留布局高度。验收覆盖空白会话显示、首轮开始后隐藏、重新进入空白会话及预设选择。

`D-06.38` GPUI 会话标题区使用锁定版 `dsh-client-ui-subagent` 的子智能体目录和 `dsh-client-ui-agent-team` 的任务区。目录读取当前根会话的授权投影，沿已验证的父子关系展开。使用已有子会话界面承载主区和侧栏两种打开方式。验收覆盖运行态、嵌套目录、团队任务、键盘展开、打开目标及跨会话隔离。

`D-06.39` GPUI 会话标题区使用锁定版 `dsh-client-ui-jobs` 和 `dsh-api-job-controller` 显示后台作业。列表和输出从当前会话的作业注册表订阅。展开触发输出跟随，收起和切换会话释放订阅。保留原包的两次停止确认、已结束作业折叠和清除显示。验收覆盖运行到结束的状态、输出续读、停止以及跨会话隔离。

`D-06.40` GPUI 标题栏及左栏会话行使用锁定版 `dsh-client-ui-schedule` 的任务入口和活跃标记，共用原包目录状态。详情从当前会话打开现有任务详情。单个活跃任务直接打开详情，多个任务沿用原包菜单及删除。验收覆盖目录更新、单项和多项、会话归属和删除回执。

`D-06.41` GPUI 主窗口挂载锁定版 `dsh-client-ui-schedule` 的 `sidebar.session.row.hover` 与 `conversation.chat.turnTail`。悬停详情和左栏活跃标记使用同一份目录状态，只显示悬停行关联的任务。宿主按悬停卡片宽度排列原包图标、任务名和时间文本，长标题在任务正文列折行。消息卡片由原版定义投影同一回合已提交的 `schedule_create` 调用和结果，在回合结束后显示，历史重开沿用相同路径。原包在成功取得最新目录后更新任务名称或已删除状态。打开详情按当前会话和卡片记录中的任务身份路由到现有侧栏。验收覆盖悬停位置、文本折行、会话归属、历史恢复、失败及无效结果、改名和删除。

`D-06.42` GPUI 空白会话欢迎区保留锁定版 `dsh-client-ui-conversation` 的鱼形图标悬停逻辑。宿主接收原包的 SVG 路径关键帧和样式变换，以原有 1.6 秒周期绘制曲线形变和轻摆。Windows 系统关闭客户区动画时显示静态图标。验收覆盖进入和离开图标、减少动态效果、离开空白会话以及栅格化后的帧差异。

`D-06.43` 空白会话欢迎区用锁定版 `dsh-client-ui-brand-official` 的 `conversation.hero.frame` 显示像素鲸。原包在空白处收到主要鼠标按键点击后读取随包 WebP 图集，并控制播放时长及点阵、文字的交替。GPUI 提供可见尺寸、缩放和系统动画偏好，并在欢迎区内容下方绘制原包 Canvas 指令。控件保留各自的点击和焦点。离开欢迎区时取消待完成的图集请求、卸载原包动画并回收画面。验收覆盖图集校验、两种绘图、减少动态效果、切换会话与前台点击区域。

`D-06.44` GPUI 会话标题栏使用锁定版 `dsh-client-ui-sidebar-right` 注册的 `conversation.session.header.corner`。原包决定侧栏展开时入口的可见性，并提供图标及本地化标签。宿主将原包 SVG 横向翻转，传入当前会话的侧栏状态，校验会话身份后调用现有右侧栏入口。验收覆盖打开、收起后重现、暂不可用和会话切换后的旧事件隔离。

`D-06.45` GPUI 会话标题栏挂载锁定版 `dsh-client-ui-context-menu` 的省略号按钮、弹层和动作注册表。导出及反馈条目沿用锁定版 `dsh-session-log-export` 的菜单贡献。重命名、分叉、置顶、归档及会话插件保留既有入口。Rust 在执行时核对选中会话和动作可用性，继续负责系统剪贴板和另存为。菜单打开时定位到可选项，Escape 和 Tab 可关闭并返回按钮，切换会话清理原菜单。验收覆盖键鼠、禁用项、当前会话导出与跨会话隔离。

`D-06.46` GPUI 左栏底部以原版账号栏的 44 逻辑像素行和 24 逻辑像素圆形头像显示默认用户图标。入口沿用锁定版 `dsh-client-ui-settings-general` 的可用性、本地化辅助标签和设置面板焦点交接。账号菜单、账号通知和「导入官方会话」按钮移出主界面范围。验收覆盖键鼠打开、禁用、重复打开和设置关闭后的返回。

`D-06.47` GPUI 消息区以锁定版 `dsh-client-ui-workflow-run` 的事件定义投影已提交的 `tool-workflow/*` 记录，由原包 `conversation.chat.node` Slot 显示阶段、成员和运行状态。实时更新与历史恢复使用同一事件顺序。发送打开成员的事件前核对当前会话、对应运行及成员身份，复用已有子会话导航。验收覆盖阶段展开、成员完成与取消、一次运行内的多阶段、历史重开及切换隔离。

`D-06.48` GPUI 主窗口的当前会话标题挂载锁定版 `dsh-client-ui-conversation` 原包。宿主传入 Rust 会话标题，并按会话身份挂载和接收事件。标题保持单行裁切，与工作区名称左对齐。重命名沿用双击标题、更多菜单和既有快捷键，三个入口共用原包重命名表单，替代单独的 Rust 铅笔按钮。验收覆盖标题保存后更新、窄宽度、空白会话卸载及切换后的过期事件隔离。

`D-06.49` GPUI 消息区在回合结束后使用锁定版 `dsh-client-ui-plan` 的 `submitted-plan` 定义投影本回合已提交的计划，由原包 `conversation.chat.turnTail` 显示同一回合中的计划。标准工具调用及 PTC 派发沿提交顺序进入投影，PTC 按其根调用归属回合，历史重开使用同一原包定义。点击卡片在消息区展开原包计划文档，宿主负责 Markdown 和滚动定位。验收覆盖多个计划、历史派发记录、预览关闭及会话切换后的旧事件隔离。

`D-06.50` GPUI 模型菜单挂载锁定版 `dsh-client-ui-agent-team` 的开关。仅在当前父会话所选预设支持团队协作时显示，开关状态以持久化记录和预设默认值为准。已有模型回合的会话停用时，由原包弹出确认框。宿主复用现有 `agentTeams/setEnabled` 服务，按会话校验写入条件；失败由原包显示并允许重试。验收覆盖键鼠操作、停用取消与确认、写入失败、会话切换隔离及历史状态恢复。

`D-06.51` GPUI 复用锁定版 `dsh-client-ui-sidebar` 的 Windows 左栏开关及新建会话控件。展开时控件位于左栏，折叠时主窗口内容顶部承载两个原包图标按钮，工作区树与导航移出布局。Ctrl+B 与鼠标、键盘操作原包开关共享当前窗口的布局状态。窗口宽度低于 1024 逻辑像素时默认折叠，手动展开仅影响当前窄窗区间。跨过 768 逻辑像素时重置窄窗覆盖。返回宽窗后恢复本窗口此前的宽窗状态。验收覆盖鼠标、键盘、焦点、快捷键、窗口宽度切换及折叠态新建会话。

`D-06.52` GPUI 消息区把已结算的目标、计划、反馈、导出、手动压缩与团队命令结果交给锁定版 Chat 的命令投影和节点，`/team` 使用注册在 `conversation.chat.commandview` 的原包专用卡。手动压缩只关联同一会话、同一命令的已提交检查点和引用摘要。由原包显示状态、折叠摘要、多行正文和 Markdown。验收覆盖实时结算、历史恢复、错误和空结果、键鼠展开与切换隔离。

`D-06.53` GPUI 工具区从锁定版 `dsh-client-ui-skill` 挂载 `tool.call.toolview` 中的 `skill` 条目。标准工具和 PTC 子调用使用现有工具事件投影，由原包决定准备、运行、成功、失败和中止的显示。通用宿主投影原包的行高、图标状态、焦点及滚动。检查按钮复用同一卡片和调用 ID 的现有详情操作。验收覆盖标准工具、PTC、键鼠展开、失败摘要及跨会话切换。

`D-06.54` GPUI 输入菜单挂载锁定版 `dsh-client-ui-skill` 的 `/` 来源，通过当前会话的 `skills/list` 提供按有效预设过滤的目录。原包确定排序、技能提示和写入草稿的明文。历史和实时消息根据已提交的 `skill-invocation` 将技能名限制在对应输入批次，原包文本规则负责装饰已确认的匹配 token。点击引用时，原包用同一会话的技能目录定位资源，宿主通过会话授权接口读取文件并打开 GPUI 浮动预览。验收覆盖禁用、迟到目录结果、历史归属和切换隔离。

`D-06.55` GPUI 工作区根挂载锁定版 Chat 的 `shell.overlay` 额度提醒。当前或后台受管回合实时提交 `turn/end` 的 `QUOTA` 或 `ACCOUNT_QUOTA` 错误时，主窗口将该事件交给原包的实时订阅，由原包决定显示和自动消失。提醒在会话切换期间保持挂载。历史恢复只更新会话错误卡。GPUI 主窗口使用原包通用提醒，账号充值入口由原版账号宿主承载。验收覆盖真实 HTTP 402、后台回合提交、宿主启动时的待投递、切换会话和历史重开。

`D-06.57` GPUI 虚拟消息列表尾部挂载锁定版 Chat 的 `conversation.chat.flow` 运行状态。状态绑定当前受管回合和已提交的开始时间。切回运行中的会话按原开始时间显示计时。停止至结算之间用原包隐藏状态保留行高。结算和切换后清理旧状态。鲸尾使用原包 APNG 和主题色，系统减少动画时选择原包静态 SVG。验收覆盖首次等待、计时更新、来回切换、停止结算、暗浅主题、减少动画和消息列表滚动。

`D-06.58` GPUI 在读者离开当前会话底部时投影锁定版 ChatView 的「回到底部」按钮。按钮沿用原包图标、本地化标签和浮动外观，位于消息区底部并避让轮次导航。鼠标与键盘触发同一个原生滚动动作，跳到 GPUI 虚拟列表底部，恢复后续消息和运行状态的尾部跟随。到达底部、归档及切换会话时清理旧入口和过期动作。验收覆盖离开底部、滚动回底、鼠标、键盘、运行中新增消息和跨会话隔离。

`D-06.59` GPUI 使用锁定版 ChatFlow 在运行提示前显示启动新回合的待提交消息。原包拥有多行正文、文件卡、图片缩略图及复制动作。宿主提供本轮请求身份、提交时间和受管附件句柄，并按设置遮盖凭据。确认提交后由已提交消息接替回显。拒绝或提交前失败时恢复草稿及附件。挂起会话时保留待确认的本地请求，切回仍未提交的会话可恢复回显。验收覆盖纯文本、文件与图片、附件顺序、确认替换、失败恢复及会话切换。

`D-06.60` GPUI 使用同一锁定版 ChatFlow 在运行提示下方显示插入消息。宿主按消息 ID 用 `next-step` 收件箱里的用户消息接替本地回显，并按设置遮盖正文中的凭据。非用户条目保留在收件箱索引中。Host 改投 `next-turn` 时由待发送队列接替回显。宿主从会话历史恢复收件箱，应用后台回合收到的更新，并在 `next-step` 移除条目时清理回显。验收覆盖运行状态与插入的顺序、收件箱确认、插入改投、正式消息接替及运行中的会话切换。

`D-06.61` GPUI 向锁定版 Chat Client 提供回复与展开后的推理正文中有围栏的 Markdown 代码块。宿主按语言派发至原包注册的 `conversation.chat.markdown.fence`，将输出嵌回对应段落。原包负责 `diff`、`patch` 与 `math` 的视图选择，流式公式先显示源码，回合结算后显示公式。通用宿主提供共享代码控件的按钮、剪贴板接线、换行和横向滚动，GPUI 绘制语法高亮、差异行与公式。验收覆盖嵌套代码块的顺序、缩进保真、独立换行、流式结算和会话切换。

`D-06.62` GPUI 将已提交的 `/goal` `command/run` 交给锁定版 Goal Client 的 `command-input` 条目。原包负责回显正文和实际执行的命令标签，通用用户正文宿主应用凭据遮盖及换行。回显按已提交事件顺序出现在独立的命令结果前面。空闲提交使用本次命令的已提交回执，运行中的回显跟随所属会话的事件流，历史恢复使用相同的原始事件。验收覆盖空参数、多行目标、正文内重复的 `/goal`、成功与失败结果、运行中切换和重开会话。

`D-06.63` GPUI 将 Cordis 工具调用及其已提交结果交给锁定版 Client 的 `tool.call.toolview`。标准调用和 PTC 子调用均保留真实结果序号。宿主通过锁定 Host 的只读清单查询提供所选会话的插件登记和运行状态。原包负责源码页签、结果与状态显示，以及已挂载运行卡之间的先后判断。通用宿主接线键盘操作、查看详情、复制和滚动。Host 已运行且含 Client 半部的包显示原包的「Client 待激活」。验收覆盖准备与结算、源码切换、运行替换、停止与移除刷新、会话隔离和历史序号。

`D-06.64` 展开的 GPUI 左侧栏挂载锁定版 Client 的 `sidebar.footer.action`。管理面板读取同一 Host 的跨会话清单，原包依据当前选中会话分组。通用宿主在入口上方布置弹层，并转接版本选择、滚动、外部点击和 Escape 焦点返回。启动或更新仅含 Host 半部的已定义版本、停止、移除和拒绝待审批请求均发给原 Host。发起操作前核对清单中的归属与版本或审批请求 ID。操作归属于当前 Rust 会话时复用现有会话绑定，使原版网关能解析其 Session 和 Agent。操作其他会话时沿用共享 Host 已绑定的 Agent。[回归记录](../progress/m1.md#m12--原包-cordis-管理面板)

`D-06.65` 用户可在当前所选会话的 Cordis 面板启动含 Client 半部的版本。Rust 启动锁定 Host 上的精确插件版本，核对下发的插件 ID、版本 ID、运行 ID，再交给当前消息区 Worker。Worker 独立 JavaScript 上下文中的锁定版 Client Runner 求值、应用和撤回注册，数据通过 JSON 传递。GPUI 使用通用宿主渲染原版运行卡及其业务插槽，转接支持的样式和输入事件。装载失败、超时或会话切换导致回执失效时向原 Host 结算失败。业务视图只属于精确的活跃运行，撤回和会话切换释放视图。更多注入服务和实际窗口验收仍待完成。[回归记录](../progress/m1.md#m12--原包-cordis-client-运行卡)

`D-06.66` 用户可批准当前会话内的模型请求，选择仅允许该版本，或同时允许该插件后续版本。Rust 从原 Host 清单核对审批请求 ID、归属、版本、运行模式和待审批状态，按原版请求结算确认。消息区在观察到当前会话明确标为已有授权的待装载请求时自动恢复，沿用同一套装载和结算流程。Client 装载及业务视图的 `host.call` 走原版 `dynamicCordisRunner/invoke`。转发前核对当前会话与活跃运行 ID，按 Worker 代次回送结果，切换或撤回后丢弃迟到回执。[回归记录](../progress/m1.md#m12--cordis-批准与-host-调用)

`D-06.67` 动态 Client 可声明注入 `timer` 和 `theme`。通用宿主为每个 Client Fiber 管理原包 `TimerService` 的定时、取消和卸载清理，并将当前 GPUI 配色输入原包 `ThemeRuntime`。主题令牌覆盖与 `theme/change` 由原包计算，CSS 变量通过通用样式转换作用于所属 Cordis 业务视图。业务视图继承所选配色，覆盖层和计时器在撤回后随运行释放。应用级设置写入见 D-06.74。[回归记录](../progress/m1.md#m12--cordis-定时器与主题服务)

`D-06.68` 仅切换深浅配色时，消息区更新当前 Worker 呈现并保留会话代次、Cordis Client 运行、React 控件状态和待处理 Host 请求。通用宿主通过隔离环境中的系统配色事件通知原包 `ThemeRuntime`，触发 `theme/change` 和该运行的主题令牌重算。切换会话仍撤回旧视图并取消所属请求。后台验收核对控件身份、深浅配色、切换中的 Host 回执及会话隔离，实际窗口布局另行验收。[回归记录](../progress/m1.md#m12--cordis-配色切换)

`D-06.69` 通用宿主从原版运行卡读取 `tool.view.cordis` 的声明，并向所属 Client 提供 `slots.inject`。受原版 Guard 约束的注册支持普通回调和生成器，注册和清理归属于当前 Client Fiber。运行卡可以先打开，稍后显示已注册的业务控件。同键的新注册接管呈现，释放后回到先前的有效注册。关闭卡片视图时保留该运行的插槽注册，撤回运行时释放注册和视图。控件接收宿主绑定的 `sessionId` 和运行身份，并可通过声明中的 `inject(sessionId)` 派生属性。[回归记录](../progress/m1.md#m12--cordis-业务插槽注册)

`D-06.70` 通用宿主向当前业务控件提供标准的 `useSessionStatus(select, equal?)`。其快照以所属会话 ID 为键，包含真实回合运行状态和最高优先级待处理交互的 `kind`、`key`、`sessionId`。按原版顺序优先显示计划审阅，其次是可见的提问和审批。各交互由对应的原版卡片接收回应。状态更新沿用消息区代次，保留已装载的 Client、控件与在途请求。会话切换的首帧携带新会话状态，旧代次更新失效。[回归记录](../progress/m1.md#m12--cordis-业务控件会话状态)

`D-06.71` 当前 GPUI 主会话的 Cordis 业务控件可调用 `useSession(select, equal?)`。该快照与 `useSessionStatus` 从同一份更新读取当前回合状态，并提供原生会话的空白状态、提交尝试和首轮等待。主窗口按完整历史打开会话，待提交回显由消息区承载，提交回执与已记账的消息或 Inbox 条目直接交接。会话切换重置旧绑定的提交尝试和首轮等待。[回归记录](../progress/m1.md#m12--cordis-业务控件会话快照)

`D-06.72` 当前 GPUI 主会话的 Cordis 业务插槽提供 `useProjection(key, select?, equal?)`。通用宿主通过锁定版 Host 的 `session/control` 取得快照和增量，按会话 ID 和快照序号接续实时更新。控件仅订阅其读取的键，保留原包的投影值和缺失状态。凭据由会话宿主和外层 Worker 持有，隔离的业务运行只接收对应投影值。会话切换或最后一项订阅释放后关闭流，连接恢复时重读当前快照。[回归记录](../progress/m1.md#m12--cordis-业务控件会话投影)

`D-06.73` 模型、权限、Agent 模式和标签选择器使用通用宿主的锚点定位。弹层在触发器上方打开，模型右对齐，其余左对齐。弹层超出窗口时由 GPUI 将其移入可绘制区域。Esc 交由原版选择器处理，弹层收起后焦点回到原触发器。浅色和深色分别核对锁定版模型与权限选择器的常规位置、窗口边缘和键盘焦点。[回归记录](../progress/m1.md#m12--原版输入选择器定位与焦点)

`D-06.74` Cordis 业务控件可通过原包 `ThemeRuntime` 的 `setTheme`、`setFontSize` 与 `setFontFamily` 修改现有的 `ui-theme` 设置。装载时读取锁定 Host 返回的主题设置。消息区宿主按请求顺序转发该命名空间的字段写入，使用原版修订号与设置校验，并把已接受的快照或拒绝后的当前快照反馈给原包服务。会话切换废弃旧视图的回执和未转发请求。主窗口沿用现有偏好更新路径应用外观与正文字号，消息区内保留布局变化前的业务控件状态和在途请求。[回归记录](../progress/m1.md#m12--cordis-原版主题设置写入)

`D-06.75` 原包自动化任务、后台作业和子智能体目录的锚定弹层各自使用 GPUI 滚动区。原包仍决定键盘焦点移动的目标。通用宿主按实际布局把目标滚入最近的弹层滚动区，收起弹层时释放它的滚动状态。验证覆盖长列表的弹层边界、滚轮、子智能体目录的 Home 和 End，以及三个菜单的 Escape 焦点返回。[回归记录](../progress/m1.md#m12--标题栏目录的焦点与滚动)

`D-06.76` GPUI 主窗口以通用 React 宿主承载锁定版 `dsh-client-ui-shortcuts` 的 `shell.overlay`，用原包命令 `shortcuts.open` 打开和收起。Windows 默认入口是 Ctrl+/。目录支持搜索，显示有效绑定及固定命令。已有 `keybindings.json` 由原包协议只读解析，有效绑定继续派发到现有 GPUI 动作。编辑、录入、重置和侧栏独立启动按钮移出 GPUI 主界面范围。验收覆盖打开与关闭、查找、已有绑定的读取和派发、配置文件内容及焦点归还。[接入记录](../progress/m1.md#m12--原包快捷键参考面板)

`D-06.77` 原包 Cordis 运行卡中的单行和多行业务文本框，通过通用宿主使用 GPUI 输入状态及作用域样式。受控字段根据业务 React 组件本次接受的值回写，非受控字段保留用户输入。按字段和编辑序号核对回执。焦点和编辑状态归属于当前卡片及消息区代次，视图撤回时释放订阅。输入法组合期间由 GPUI 保管标注文本，提交后将确认的编辑发送给原包，并更新暂停期间收到的控件值。组合期间输入法优先处理键盘。验收覆盖键盘输入和提交、连续编辑、业务规范化或拒绝、配色变化、会话切换和原生输入接口的组合文本。[窗口验证](../progress/m1.md#m12--cordis-业务文本框窗口验收) · [组合输入](../progress/m1.md#m12--cordis-文本框组合输入)

`D-06.78` 通用宿主读取未改动的 DSH Client 样式和主题插件变量，复用布局、悬停前景和背景、键盘激活及鼠标按下与释放的规则。外部释放只通知当前手势的拥有者，不得阻断其他控件。以相同原包和业务数据对照原版浏览器与直渲树的布局、主题和操作结果，并在隐藏 GPUI 主窗口验收命中区域与跨控件交互。浏览器仅作测试基准。

`D-06.79` 将 D-06.78 对照扩至 `/`、`@` 候选菜单、权限菜单、左栏会话入口、技能工具卡和后台作业弹层。两侧使用锁定原包和一致业务输入，对照交互前后的状态与动作，隐藏 GPUI 验收控件布局。弹层优先采用原包 CSS 尺寸，保留主窗口可用空间约束。

`D-06.80` 复用 D-06.79 的原包对照，覆盖设置分类、插件管理操作和会话列表。验证锁定版原包的控件布局、状态和动作。使用隔离数据，不修改真实配置、插件或会话。

`D-06.81` P0 收尾。通用宿主解析原包复合选择器、继承和尺寸约束，左栏、工作区与选择器优先复用 CSS。弹层关闭与焦点恢复不跨视图，已消费事件不得重复分派。按 D-06.78 对照模型、审批、提问、任务清单和待发送队列，验证多种窗口尺寸并回归主窗口。

`D-06.82` P1 首批。锁定原包通过公共上下文注册，按视图或会话隔离服务、事件与副作用。仅在所需服务齐备时注入，关闭或注册失败后逆序释放，重复清理不重复调用。以生命周期单测、原包交互与隐藏窗口回归验证。

`D-06.83` P1。静态与动态 Client 共用 Slot 注册、查找、订阅和作用域释放。支持同名入口卸载后恢复前项，服务按声明注入。动态 Cordis 保留隔离域、既有授权和业务 Slot 限制。公共渲染器处理选项、工厂、语言与回退。移除重复样式覆盖，验证动态换版、卸载和原包布局。

`D-06.84` P1 收尾。分区挂载按语义入口投影，行操作的显隐以原包父级悬停、组合类和后代 display 为准，自动化任务采用原包文本流、折行及列布局。以原包对照、行切换和隐藏窗口回归验收。

### D-05 内置桌面 Client 的原生承载

保留该原生适配实验及已有结果。实施优先级按 [D-06](#d-06-原版-react-client-直渲-gpui) 调整。

参照锁定版 `dsh-v0.2.2-rc.5`。斜杠菜单读取当前会话预设的有效命令目录，保留既有内置命令的提交方式。目录中暂未适配的命令应显示原因。会话切换、插件启停和预设变更使用对应目录。附件仍可从原生输入区选择。引用、模型与权限选择、审批、计划审阅及提问的原生入口按 Client 装配，沿用同一会话状态和已有安全约束。

逐项验证无 CEF 时的目录、键盘与选中操作，启停后可见状态和重启恢复，以及会话切换后动作归属。对照原包交互和 v4 日志验证实际提交。现有 Web 兼容入口按 D-02 验收。[P-0006](../proposal/0006-native-desktop-client-ownership.md)

### D-04 桌面基础界面对齐

以 Windows 随包版 `dsh-v0.2.2-rc.5` 的桌面界面为参照。空白新会话的标题、工作区选择和输入区在主会话区居中。首轮开始后，输入区回到下方，消息正文左对齐。侧栏的「新会话」用居中的图标和文字，插件和自动化入口左对齐。搜索、归档筛选、添加工作区、附件、发送、停止和右栏使用带提示的图标按钮。会话的分叉、置顶、归档等收在标题栏「更多操作」，模型、权限和「继续生成」显示文字。

重命名和停止活动后归档使用居中模态框。重命名打开时选中现有名称，Enter 提交，Esc 取消。归档确认列出受影响的回合、作业及自动化任务，取消后仍可继续运行。工具审批和计划审阅在所属会话输入区上方展示。

输入区用同一个入口显示当前模型和推理强度，展开后分别进入模型目录和推理档位。模型按提供方分组，目录超过四项时可搜索。选择沿用现有会话与 Desktop profile 的保存约定。归档确认等待后台回执时保留活动说明，显示进度并锁定确认和取消。

会话输入框下方居中显示会话统计、Token 用量与上下文占用。详细模式从相应指标向上打开详情，精简模式保留输出速度和缓存命中。上下文占用使用已记录的请求容量及最近一次提供方输入用量，以其后的会话内容变化估算下一次请求的占用。等待当前模型的请求容量或缺少用量时隐藏上下文指标。验证目录搜索、会话内切换、统计详情的打开与关闭，以及请求用量、内容追加、压缩和重开后的上下文占用。

主窗口左下角的设置入口打开带分类导航的原包面板，验收通用设置的主题与会话字号，以及模型提供方的现有连接配置。复用 Desktop profile、原包设置服务和凭据存储。验证设置保存、即时更新及重启恢复，并复验设置关闭后回到原会话及右栏。官网跳转与网页账号登录在本条验收范围之外。

空白 profile 第一次进入设置直接选中通用分类，内嵌 Web Client 跳过预览提示和自动凭据引导。设置内容就绪前，原生面板显示加载状态。启动失败或等待超时显示错误，关闭后可重试。验证使用空白 profile，覆盖首次打开、切到模型、关闭后重开。

同窗设置的外框、分类导航及所有内容由原包样式决定布局、圆角、配色、字号和控件状态。DSH 主题插件统一管理浅色、深色、跟随系统和已保存的主题偏好，GPUI 读取同一份设置同步会话外观。原版控件负责输入校验、提交、弹窗、焦点和关闭。验收对照两种外观的背景、选中项、表单与焦点状态，并复验外观切换和模型表单操作。

内置插件和 Agent 预设沿用 DSH 主题插件及原版样式。插件搜索、列表、展开详情、预设选择、使用说明和配置查看沿用原版控件。验收覆盖浅色和深色的卡片、选中项、搜索与预设对话框，以及相关键盘和关闭操作。

接受发送操作后立即显示输入摘要和提交状态。会话记录落盘时转为正式消息，在收到模型输出前显示等待状态，随后逐步展示回复。提交失败且输入未落盘时恢复草稿。实时和重开的会话正文仅展示允许的用户消息来源。系统提示、技能目录和工作目录提示继续进入模型上下文与会话记录。

侧栏按工作区显示可独立展开的会话树。点击目录行只展开或折叠，点击子会话才打开所属会话。多个工作区可同时展开，展开状态随 Desktop profile 恢复。目录行的新增按钮在该目录打开空白会话。空白会话的工作区选择器继续选择新会话目录。首次无历史直接从 `target/debug/dshr.exe` 所在目录启动时，以项目根目录作为初始目录。验收覆盖两个工作区同时展开、折叠当前会话所在组、按行导航、重启及真实工具读取。

同一个回合内相邻的思考和工具调用进入同一个过程组，可用同一处控件展开和收起。流式回合中过程组展示思考或执行状态，落盘后保留工具详情与思考原文的独立操作。可见回复留在组外并结束之前的过程组，新回合从新组开始。实时与重开后的会话使用同一组规则。

在同一 Windows 环境对照两端空白新会话、已有会话、弹窗与设置截图。用键盘和鼠标验证主按钮、重命名和归档确认，以及设置的打开、修改和关闭。用隔离 profile 与本地模型端点核对持久化及请求。[M1.2](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件) · [锁定安装包](../progress/evidence/m0.1/baseline.json)

### 验收要求

输入框的文件引用（`D-01`、`D-02`）遵循锁定版 `dsh-client-ui-reference`、`dsh-client-ui-input-trigger` 和 `dsh-file-reference-local` 的主要交互。在光标处输入独立的 `@` 可按相对路径搜索「文件与文件夹」。会话恢复已记录且仍位于工作区内的当前目录。候选支持模糊匹配、目录限定和上下键导航，Tab 或目录箭头展开子目录，路径面包屑可返回上级，Enter 选择，Escape 收起。含空格的文件路径使用引号，提交保留相对路径原文。已发送的文件引用显示文件图标和名称，点击在同一会话打开原包文件预览。验证覆盖含空格路径、排除目录和越界查询、v4 消息、工作目录变更后的恢复，以及原版文件预览显示的内容和绑定的会话。

会话引用（`D-01`、`D-02`）按标题、会话 ID 和工作区匹配 DSHR 保存的会话。同工作区优先，当前会话的直接子智能体显示在单独分组。当前会话不列为候选。复制和提交选中引用时沿用原版 `@[名称](dsh-session:…)` 格式，提交时由锁定版 `dsh-session-reference` 校验和解析。同一消息的重复来源只捕获一次，最多三项。原包用已提交的可见用户及助手文本构造不受信任的快照，记录来源日志的格式和截止序号。超出模型对应字节预算时，裁剪预览并尝试保存完整投影。完整投影在引用会话名下保存，以已提交的引用上下文授权读取。模型调用接收相邻的可读用户消息和快照。会话正文仅显示引用标签。验收核对跨工作区选择、重启恢复、拒绝无效引用、模型输入顺序、Unicode 及长快照分块。

消息内的「引用文本」沿用锁定版 `dsh-message-quotes`（`D-01`、`D-02`）。在同会话原版窗口选择可见正文，点击「引用文本」后可在草稿中移除该选段或随用户输入发送。Rust 保存原包提交的逐行 Markdown 引文和后续正文。GPUI 从同一消息识别行首显式、非空的引文，显示字面摘要。引文中的 Markdown 和路径保留字面含义。开启凭据遮盖时，含已识别凭据的引文沿用原来的逐项遮盖和显示控件。停用插件后，两端均按普通用户文本显示。验收核对原版草稿操作、v4 原文、GPUI 恢复、启停和重启。

GPUI 在用户消息和回合最终回复下提供消息操作（`D-01`）。复制用户消息保留原始文本和引用标记。复制助手回复按原顺序拼接该回复的文本块，推理、工具和附件各自留在原视图。流式输出结算后才提供该回复的操作。「从此处创建分支」从符合条件的回复所在回合的已提交结束序号创建副本，并在同一工作区打开。回复之后仍有回合活动或终态为错误时只提供复制等适用操作。验收使用多个文本块和两轮会话，核对剪贴板原文、分支截断及源日志哈希。

GPUI 候选面板与输入框等宽，「子智能体」分组在「对话」之前，使用相同的会话图标。候选显示原版单位的相对时间，优先使用目录已读取的最后一次直接用户输入时间，缺失时使用创建时间。跨工作区候选同时显示位置。用兼容窗口和 GPUI 在同一父会话分别选择直接子智能体并发送，核对各自消息之后的快照是否使用同一子会话和截止序号。

GPUI 草稿的引用标签与路径或会话 URI 关联。方向键移过整个标签，选区跨过标签时包含整个引用，退格、Delete 和剪切整项移除。复制将选区中的标签转换为原始引用文本。进程内切换会话保留标签顺序及绑定，同名标签各自保留绑定。确认含空格的目录时写入闭合引号。草稿中的文件标签支持点击预览。用实际窗口核对是否整项删除、切回是否恢复和是否打开正确文件。用 v4 日志核对带空格的路径及会话引用的实际提交内容。

原版输入框沿用引导候选及引用节点。两个候选接口只为兼容窗口绑定的会话提供查询。会话候选可列出 DSHR 中另一个工作区的来源，来源会话历史仍由 Rust Core 在受理引用后读取。文件候选从绑定会话已提交的当前目录搜索。当前目录失效或在工作区外时使用工作区根目录。启停原包服务改变对应候选的可用状态，配置保存在 DSHR 专用 profile。验证原版窗口内的选择、展开和发送，核对 Rust v4 中的引用内容、发送请求 ID 和快照水位。本机隔离 Host 验证未认证请求和其他会话 ID 被拒绝，以及停用状态在 Host 重启后保留。

GPUI 从同一 profile 读取原包的引用启停状态。停用 `file-reference-local` 或 `session-reference` 分别移除对应候选，重新启用时重新查询光标处的引用。停用 `ui-reference` 或其依赖的 `ui-input-trigger` 会移除候选及消息中的引用控件，并暂停草稿引用的点击预览和发送。草稿保留引用和原内容，启用后可继续发送，移除引用标签后可发送余下文本。停用 `session-reference` 时，Rust Core 以原文受理直接输入的会话 URI。使用原包插件管理器验证即时关闭及恢复，重开应用核对保存的状态，并用 Rust 日志核对发送和快照。

已发送用户消息的凭据遮盖遵循锁定版 `secret-mask` 的可识别格式和显示范围（`D-01`、`D-02`）。提供商密钥与令牌保留原包规定的短前缀，地址中的密码整体遮盖，私钥块保留原包规定的边界与换行。启用时每项凭据可独立显示或隐藏，重新打开会话时默认遮盖。GPUI 使用带焦点边框的眼睛按钮，Tab 与 Shift+Tab 移动焦点，回车或空格切换当前凭据。切换后焦点保留，其他凭据按各自的状态显示。插件管理器应用启停后，GPUI 读取同一条 profile 配置并清除当前已显示的选择。重新启用从默认遮盖开始，重启从已保存的启停状态恢复。原版 Web Client 使用随包控件。复制消息、模型输入和会话日志沿用原文。验证覆盖普通文本、嵌套凭据、UTF-8 与多行私钥，以及同一 Rust 会话在原生和兼容窗口的独立显示、热切换与重启恢复。

随包自动化任务以锁定版原包定义的任务、触发规则、目标和投递回执为准（`D-02`）。GPUI 侧栏的「自动化任务」打开原版管理面板。桌面进程在运行且有已开启任务时维持一个原包计时宿主，管理窗口关闭或切换会话后继续调度。桌面重启时检查独立 profile 的原包任务存量，有已开启任务才启动后台计时。Rust 以目标会话 ID 从本地存量恢复实际工作区和权限，在会话写入租约下将原包消息 ID 和 `schedule` 来源写入下一回合队列，持久化后确认。运行中由目标会话的执行器在检查点写入。相同 ID 和内容重试时返回待执行或已接纳状态，已有 ID 的不同内容须拒绝。验证覆盖重开、切到其他会话、关闭管理窗口、处理中重复投递、已消费后重试、归档及委托会话拒收。

自动化任务的新建目标采用原包的 `new_once` 和 `new` 规则（`D-02`）。`new_once` 在任务创建时预留会话 ID，第一次投递成功后转成固定的 `session` 目标。`new` 在每次执行前持久化预留 ID，创建失败后的重试沿用该 ID，下一次执行按原包间隔重新预留。Rust 核对独立 profile 中的预留 ID、工作目录和请求预设，再创建持久化根会话。省略工作目录时使用 DSHR 桌面进程的启动目录。省略预设时使用原包默认预设。首条投递使用原包命名，无标题时在会话写入租约下记录，已有标题保留。创建和投递期间保持当前原生会话选择。验收核对首次预留、失败重试、后续执行、目录、预设、原包标题及同一 ID 的 Rust 回执。

原版自动化任务页的会话名册包含 DSHR 已保存且有权访问的根会话摘要（`D-01`、`D-02`）。规则详情与运行记录按原包规则展示标题和可打开状态。点击关联会话时，GPUI 用回执或任务保存的 ID 重新解析 Rust 会话和工作区，按现有会话导航打开。已归档、不可访问或未创建的目标按原版状态禁用。原包验证固定目标时按需读取原生会话头。创建校验拒绝已归档目标。验收覆盖跨工作区规则链接、投递记录链接、归档禁用以及选择跨工作区固定目标。

模型侧调度工具沿用有效预设内的原包定义、执行器和明确用户授权提示（`D-02`）。发起桌面回合时可按需启动后台原包宿主。Rust 校验工具目录、调用会话与工作区，原包在有效预设作用域内执行 `schedule_create`、`schedule_list`、`schedule_view` 和 `schedule_edit`。标准回合持久化原包工具结果，原版会话从日志还原创建卡片。PTC 先提交嵌套派发，再返回原包内容和结构化结果。调用者的目录及预设按原包的 `new_once` 和 `new` 规则记录。最小模式保持随包工具范围，委托调用按原包契约返回 `subagent_session`。验证覆盖标准、Cordis、PTC 与最小模式目录，标准和 PTC 执行，以及原版面板与会话的读回。

原版自动化任务页的「新建」和「在会话中创建」将原包本地化提示带入同一工作区的空白 GPUI 会话（`D-01`、`D-02`）。当前空白会话可复用，提示追加到草稿，附件随草稿保留。用户点发送后才保存并执行回合。归档前读取原包按会话返回的活动任务及标题。存在活动任务时要求确认，确认后先持久化归档，再调用原包的停止钩子。原包按任务目标删除该会话的活动任务，已暂停任务和其他目标继续由原包管理。验证覆盖原版两个按钮、已输入文本、发送后的任务记录、首次归档返回活动项、确认归档后的本地状态及原包任务目录。

原版任务管理页使用原包的手动新建、编辑校验、冲突复核、删除确认及运行记录（`D-02`）。编辑以任务修订时间检查并发更新。保留修改并复核后，原版页以最新任务为基础，继续编辑和保存。暂停和恢复由原包持久化。带次数上限的重复任务每次投递后保存实际回执并推进计划，规则耗尽后显示已结束。验证覆盖无效规则禁用保存、并发更新、恢复启用、关闭管理页及重启后同一任务的两次定时投递，并核对原包记录与 Rust 会话的消息 ID。

已保存会话的 GPUI 标题区提供「轨迹」入口（`D-01`、`D-02`）。M1 可使用现有 CEF 路径打开同一会话的原包轨迹，验证搜索、时间线定位以及切换会话的范围约束。`D-06.31` 记录会话正文区域的直渲试验。

兼容窗口同一会话的历史、事件订阅和可见投影须使用实际提交的 v4 事件。重连时快照覆盖当前连续序号，后续事件从快照后的序号连续投递。分页可固定旧读取点，运行中的回合不会被被动读取提前结算。原版对话和轨迹验收同时核对当前工作区、会话、消息和回合统计。

桌面重命名已有会话时，在当前工作区和会话下规范化名称，使用 UTF-8 字节上限，拒绝空标题。首条有效人类输入的确定性回退标题从相同日志提交，保留依赖的消息序号。原版入口和 GPUI 共享 `session/title` 事件及序号。通过双向投影、关闭重开、会话列表和相邻会话隔离验证。

会话置顶、归档及恢复由 DSHR 桌面在选定工作区和会话下提交。最近置顶的会话优先显示，归档原子移除该会话的置顶并保留历史与原列表顺序。归档期间禁止发起回合或变更其队列。归档前列出目标会话的活动，包括当前 Rust 回合、运行中的子代理以及原包作业注册表中仍运行或正在停止的作业。确认后提交归档状态并请求原作业宿主停止所属作业，保留已提交的历史和作业停止结果。验证覆盖原版接口、连续状态订阅、进程重开、重复操作、相邻会话隔离及回合停止。[会话列表状态](../progress/evidence/m1.2/windows-desktop-workspace-state.json)

`D-01` 的模型请求反馈使用同一 Rust 回合中已经提交的 v4 事件。GPUI 将同一 `retryId` 的尝试更新在一条活动记录上。等待退避期间显示当前尝试数和倒计时，并可展开查看延迟与原因。等待期间停止的请求在所属步骤关闭后显示已取消。最终失败及因进程退出中断的回合在所属历史位置显示原因。重新打开会话时按原日志顺序恢复。验证覆盖短暂错误后恢复、在等待中停止、重试后终止和已保存会话的读回。[Windows 模型重试与失败](../progress/evidence/m1.2/windows-model-retry-activity.json)

`D-01` 的标题生成以首条有效人类消息为输入。Rust 先提交临时标题。启用锁定版默认首条提示词提供方且当前回合使用 DeepSeek API Key 路由时，并发启动原包标题请求。先完成的结果经当前会话写入者提交，晚到的结果通过同一会话的短写入锁提交。标题任务只在原临时标题仍有效时更新，手动改名保留。原版窗口使用已提交标题投影。验证覆盖主请求返回前后的提交、请求前审计、手动改名及重开读回。[原包模型标题](../progress/evidence/m1.2/windows-desktop-model-title.json)

`D-02` 的实验性会话标题 Bundle 启用后，显式保留已保存的手动标题。其余会话的新有效用户输入按顺序和现有模型标题一起交给锁定版全提示词提供方。Rust 在审计和结果提交时确认对应的提示词与标题版本仍有效。禁用 Bundle 后禁止旧提供方提交标题结果。验证覆盖原包管理入口、多个连续回合、新输入取代进行中的标题任务，以及请求发出后禁用。[全提示词标题 Bundle](../progress/evidence/m1.2/windows-desktop-all-prompts-title.json)

`D-01` 与 `D-02` 的对话文件入口在点击时绑定当前工作区和会话。Markdown 本地路径按锁定版规则做一次百分号解码，支持 `:行`、`:行:列` 和 `#L行` 等定位写法，范围定位到首行。其他 URL 方案原样显示。成功的文件工具卡用 `path` 或 `file_path` 显示参数文件名，打开时优先采用结果记录的绝对路径。旧的顶层调用可回退到参数路径。嵌套调用需要记录路径或显式绝对参数。`read` 将正整数 `offset` 用作行号。右侧栏内的原版 Web Client 按会话已提交的工作目录解析相对路径，由原包按资源地址选择预览组件和读取文件。行号作为独立导航参数传递。会话切换后旧链接失效，原包保留当前会话权限和文件访问范围。验证覆盖相对路径、特殊字符、同资源切换行号及越出工作区的目录请求。[原版文件预览链接](../progress/evidence/m1.2/windows-desktop-file-preview-links.json)

**历史对照（已由 [D-07](#d-07-桌面运行时边界) 替代）** Windows 右侧栏将已保存会话的工作区文件、文件链接和手动终端放在 GPUI 主窗口中（`D-01`、`D-02`）。Kurogane 原型由 GPUI 的 UI 线程驱动 CEF，右栏复用一个 Chromium 子窗口。DSHR 通过原版会话服务在隔离 Host 中按需创建 Rust 会话对应的终端和文件上下文，原版 Host 持有 ConPTY 和屏幕缓冲。会话切换调用原版页面导航，返回时按原终端 ID 接续。原生 DSH 会话和实际 GPUI Rust 会话均已分别核对窗口、浏览器与页面身份、会话隔离、原 Shell PID、切换前和离开期间的输出、重新输入、进程清理以及进程树内存。[Windows 验证](../progress/evidence/m1.2/windows-kurogane-sidebar.json)

折叠时在会话标题栏的操作区最右侧显示原版图标入口，提示为「打开侧边栏」。展开后的「开始」页、文件、终端和标签栏按钮沿用锁定版 DSH 文案和控件。原版标签栏的「全屏」「退出全屏」和「收起右侧边栏」同步调整 GPUI 内嵌区域。收起后在同一会话重开时恢复原有标签。

`D-01` 的成功顶层文件变更卡从已提交的 `diffs` 结果计算增删行数及带上下文的差异。创建或写入记录缺少可用差异时，从 `write` 的内容显示写入预览。导入的 `apply_patch` 记录可显示已提交的多文件差异。展开卡片先显示精简差异，可展开全部行、复制差异和查看原始调用。错误和未完成的变更沿用调用详情。会话继续运行、切换目录或重开后，差异与文件入口仍使用调用结算时的记录。[文件变更卡回归](../progress/evidence/m1.2/windows-desktop-file-change-cards.json)

`D-01` 与 `D-02` 的 `present` 在启用该能力的标准和 PTC 模式声明现有普通文件。标准模式允许直接调用，PTC 通过原版 `run_code` 的 `tools.present` 提供绑定。解析相对路径采用已提交的会话工作目录。Rust 整批核验后，绝对路径和描述写入同一回合的 `deliverables/presented`。PTC 交付事件须匹配已提交的子调用、参数和经过核验的文件清单。Rust 核对结算结果与交付事件是否一致。源文件保留在工作区。每回合按路径保留第一次出现的位置和最后一次声明。GPUI 在完成的回复下呈现交付卡，已完成交付在重开后恢复。原版窗口以会话 ID、事件序号和文件序号查找交付，沿用工作区文件权限。验证覆盖同回合重复声明、越界与目录拒绝、PTC 拒绝直接调用、历史重开及同会话原版预览。[标准模式交付回归](../progress/evidence/m1.2/windows-desktop-present-deliverables.json) · [PTC 交付回归](../progress/evidence/m1.2/windows-desktop-ptc-present.json)

`D-01` 与 `D-02` 的工作区审阅由启用的随包记录器处理根会话回合。记录器在工具执行前建 Git 基线，在标准和 PTC 的 `write`、`edit` 修改前捕获工作区文件，在回合结束前比较变更。PTC 先校验已提交的子调用和获准的目标文件，再在落盘前等待记录器捕获。同一文件在回合内被多次修改时，原包保留第一次捕获并比较回合最终内容。文件范围与上限沿用原包配置。Rust 先存档原包摘要和逐文件差异，再提交带存档 ID 的 `workspace/changes`。兼容窗口以提交事件的会话、工作区和回合读取存档，可在 Host 重开后继续审阅。GPUI 以同一会话打开原版审阅和预览。验证包括原有未跟踪文件不计入本次变更、真实 Git 索引字节保持一致、Git 忽略文件与无 Git 工作区、越界修改与审阅请求拒绝，以及文件切换和显示选项。[原版工作区审阅](../progress/evidence/m1.2/windows-desktop-workspace-review.json) · [PTC 工作区审阅](../progress/evidence/m1.2/windows-ptc-workspace-review.json)

`D-02` 的会话导出沿用原版会话菜单、`/export`、授权和响应格式。兼容 Host 导出前同 Rust 同步当前工作区会话及可见子会话，读取从已提交记录固定的会话快照。Markdown 由原包格式化，标题和正文来自同一视图，省略推理及 Host 临时快照路径。ZIP 采用原包的 v4 JSONL、子会话目录和附件布局。`includeDescendants=false` 只包含根日志及其引用的附件。标准菜单和 `/export` 下载请求包含后代。禁止导出其他工作区的会话。`/export` 对路径和附件返回原包错误，Rust 校验命令的开始和结果后一起提交。GPUI 会话菜单通过同一个原包接口复制 Markdown 或保存 ZIP。原生命令确认写入结果后打开 ZIP 保存对话框。下载取消时保留已记录的命令结果，拒绝或未结算时保留输入草稿。运行中无需命令写锁即可导出已提交的内容。[原包会话导出](../progress/evidence/m1.3/windows-session-export.json)

`D-02` 的标准模式根会话通过进程私有 IPC 读取原版 MCP 工具定义和服务指令。原版管理器从独立的 Desktop profile 加载配置，Rust 将原包工具的名称和参数定义发给模型。派发限于目录所属的会话和工作区。每次调用前检查原包的作用域及工具代际。工具禁用或被替换后，旧目录的请求返回工具错误。取消转发到原包执行器，文本结果沿用 Rust 会话的工具结果日志。[原包 MCP 管理与原生标准回合](../progress/evidence/m1.3/windows-desktop-mcp-manager.json)

`D-02` 的 PTC 根会话使用原版执行器生成 MCP 输入与返回值类型。模型直接调用 `run_code`，程序通过 `tools` 绑定获取原包返回值及 `structuredContent`。Rust 核对已提交的嵌套调用身份、所属程序和参数后，把调用交给有效预设内的原版工具。成功、失败和超时按原版派发格式进入同一会话。程序截止后，取消信号传到 MCP 请求。资源操作使用原包提供的服务器名、分页游标和 URI，并在相应提供者连接后发布。[PTC 与资源](../progress/evidence/m1.3/windows-desktop-mcp-ptc.json)

`D-02` 的 MCP 图片按当前模型能力和原包附件规则逐批处理。成功的图片存入 DSHR 附件目录，由会话日志持久化引用。标准回合保留原包图文顺序。PTC 程序读取原始工具值，Rust 校验嵌套结果和原包生成的 `ptc-mode` 上下文后提交给下一次模型请求。大响应经 IPC 分段传输。兼容会话窗口按已加载的会话范围限制附件请求，再由原包读取并校验附件。仅文本模型和图片批次校验失败时沿用原包的文字投影。[MCP 工具图片证据](../progress/evidence/m1.3/windows-desktop-mcp-images.json)

`D-02` 的标准模式默认子代理沿用创建者的工具预设。Rust 以当前原包目录和已保存工具范围的交集发布 MCP 工具，并用已提交的委托目录与子会话头验证工作区、根会话及父子关系。原包 Host 以子会话身份执行工具，沿用根会话的服务连接。重新打开兼容窗口后，原版子会话提交入口仍按保存的工具范围恢复。Streamable HTTP 由原包 SDK 传递服务器配置中的请求头并管理协议会话，连接测试和重启沿用原版管理入口。[子会话与 Streamable HTTP](../progress/evidence/m1.3/windows-desktop-mcp-delegated-http.json)

`D-02` 的 MCP 传输配置沿用锁定版接受的 `stdio` 和 `streamable-http`。后者通过原包 SDK 处理 JSON 与 `text/event-stream` 响应。原包管理器在连接时从 DSHR profile 的凭据服务解析请求头模板。凭据缺失时原包报告 `waiting-credentials`，填入后自动连接，轮换或移除时关闭旧事件流并撤销旧工具代际。设置保留模板，管理状态与凭据描述仅返回诊断或状态信息。Windows 回归覆盖原版设置的传输枚举校验、凭据恢复、轮换、重开和移除。[HTTP 事件流与凭据](../progress/evidence/m1.3/windows-desktop-mcp-http-credentials.json)

`D-02` 的 PTC 启动子代理按有效预设读取原包 `subagent` 与 `subagent_fork` 的输入与输出定义。模型调用 `run_code`，程序获得原包形状的 `{kind: "activation", name}`。Rust 在已提交的嵌套派发后创建子会话并登记委托关系，原包按接收的提交游标继续写入派发结果和原版展示元数据。fork 继承父会话的已结算前缀。子会话使用原包 `run_code` 执行器，MCP 工具照已保存授权和当前目录取交集。原版子会话入口可在兼容窗口重开后续接同一会话。[PTC 子代理启动与续接](../progress/evidence/m1.3/windows-ptc-subagent-activation.json)

`D-02` 的 PTC 父会话按有效预设发布子代理控制和模型发现绑定。Rust 使用已提交的授权读取模型、解析同树目标并核对嵌套调用身份。成功发信返回已写入子会话日志的 `messageId`，中断按原版配置发布并停止目标的活动回合。`wait_agent` 观察本会话下一步输入，同一 `run_code` 中每条待送消息只会唤醒一次，程序结束后仍由会话正常交付。Rust 记录自身追加的队列事件和委托关系，原包通过提交游标与这些事件对齐。[PTC 子代理控制与模型发现](../progress/evidence/m1.3/windows-ptc-subagent-control.json)

`D-02` 的活动委托树按根目录解析 `lead`、代理路径及已验证的会话 ID。Rust 校验发信人、接收方及已提交的父子关系。标准和 PTC 的子代理按已保存工具授权向同树成员发信，可续接闲置同级。回执由接收方持久化后返回，消息记录发送者会话 ID，并以树内显示名称作为前缀。父回合结束且运行器仍在等待委托时，晚到消息排入下一回合。子会话在最后一次模型工具调用中直接向父级发信时，父级收到完成通知，结尾文本按原包规则省略。中断沿用祖先授权。[双向委托消息](../progress/evidence/m1.3/windows-desktop-subagent-tree-relay.json)

`D-01` 与 `D-02` 的原生会话标题栏显示从本会话已提交目录恢复的直接子代理数量，打开同一父会话的原版递归目录。所选工作区和父会话中的目录成员运行时，原生入口显示活动指示和运行数量提示。原版目录负责展开后代、显示活动状态、在主区或右侧栏打开记录。外部执行记录可在目录查看。兼容 Host 在已登记的 Rust 子回合开始或结束时发布该子会话的原版状态事件。已打开的目录持续接收状态。再次从原生标题栏打开时，兼容窗口回到选定父会话。标准工具及 PTC 子工具的创建和派生卡用任务描述首行作为摘要，点击标题或摘要展开启动回执，回执显示记录中的任务描述、名称、ID 和任务内容。成功回执经名称或旧版子会话 ID 唯一匹配本会话目录后，显示独立的「在侧栏打开」操作。原版接入层核验已挂载的父会话和子代理模式，沿用原包的 `subagentchat` 资源和工作区授权。验收覆盖实时提交与历史重开、可续接输入、一次性记录只读、多层导航、活动变化及跨范围请求。[原生入口与原版子会话侧栏](../progress/evidence/m1.2/windows-native-subagent-sidebar.json) · [原版递归目录与活动状态](../progress/evidence/m1.2/windows-original-subagent-catalog.json) · [原生卡片与活动指示](../progress/evidence/m1.2/windows-native-subagent-activity.json)

`D-02` 的 Agent Teams 开关在所选工作区的父会话写入 `team/mode`，重复提交同一状态沿用原回执语义，拒绝归档会话和其他父会话的写入。有效预设的团队服务与工具配置决定根回合可用能力。启用时标准模式发布四个原包任务工具和团队指令，PTC 在 `run_code` 内提供相同的原包绑定。创建和更新的任务只在 Rust 核验实际派发、版本和所属根会话后提交。停用后下一回合移除任务工具和团队指令。重新启用时沿用原任务数据和修订号。Team 投影及原版任务板使用同一日志，支持原版开关确认、任务详情和重开后读取。[Windows Agent Teams](../progress/evidence/m1.3/windows-desktop-agent-teams.json)

`D-02` 的原包团队工具也向启用 Team 的根会话所委托的活动直接成员开放，包括普通启动和分叉。Rust 按已提交的委托目录和活动运行器核验成员，原包以该成员身份读取、创建和更新共享任务，按所有者和领队权限核验更改并拒绝过期修订。父会话独占 `team/task` 写入租约，成员只在父会话确认检查点后收到成功回执。父会话在检查点及 `wait_agent` 期间处理成员请求，PTC 程序在等待返回后可读取同一任务板的最新修订。独立继续的子会话需要活动根会话授权才能获得团队绑定。[Windows 团队成员](../progress/evidence/m1.3/windows-desktop-team-members.json)

`D-02` 的原包回复反馈针对已提交到当前会话的助手回复。按工作区和已打开会话授权，只有 Rust 核对发起操作时的评分版本并持久化 `feedback/message-put` 或 `feedback/message-delete` 后才返回成功。无变化的重复评分和已撤回条目保持幂等。原包读回最新值处理版本冲突，并按有效配置校验详情的 UTF-8 字节数。反馈属于日志记录，不进入模型上下文。验证覆盖启用的随包控件、重开、正在运行的根会话和跨会话拒绝。[Windows 回复反馈](../progress/evidence/m1.3/windows-desktop-message-feedback.json)

`D-01` 与 `D-02` 的 GPUI 回复操作绑定已完成回合的最终助手消息 ID。按钮使用本地评分状态并将操作交给同一会话的原版反馈控件。再次选择已有评分会撤回，选择不同评分打开原版分类及详情。空的 `/feedback` 或斜杠菜单项打开会话级表单。带正文的 `/feedback` 使用随包命令，Rust 校验命令回执后记录 `command/run`、`feedback/record` 和 `command/done`。表单直接提交 `feedback/record`，命令正文按原包规则只存于反馈记录。命令或表单本身不启动模型回合。[Windows 会话级反馈](../progress/evidence/m1.3/windows-desktop-session-feedback.json)

`D-02` 的技能目录和正文采用有效预设挂载的原包提供方。原版列表从同一会话读取工作目录和预设。工作区文件技能经 Rust 校验读取范围，标准模式内置 `dsh-doc` 从锁定安装包读取，随包 Office 提供方按 Desktop 配置启用。用户消息中开头的 `/name` 保留原文，在模型步骤前仅加载允许用户调用的技能。模型目录只发布允许模型调用的技能。标准模式使用直接 `skill` 工具。PTC 使用原版 `tools.skill` 结构化接口，并由 Rust 核对已提交的子调用身份和参数。技能目录和加载正文按原包事件格式进入会话，原版工具卡和技能引用沿用同一会话。[原包技能目录与调用](../progress/evidence/m1.3/windows-session-skills.json)

`D-02` 的 `load_workspace_dependencies` 取决于有效预设下的原包工具和锁定版 Desktop 的默认运行时配置。标准模式保留原包参数与文本结果。PTC 提供原包结构化返回值，Rust 核验会话内已提交的子调用及参数。原包从官方安装目录准备运行时，Rust 串行化同一 DSHR 数据目录中的安装。首次成功调用将运行时复制到 `official-desktop/dsh-runtimes/dsh-primary-runtime`，随后按原版清单校验并复用。结果提供解释器、库目录的绝对路径和 Python 发行包版本，模型可直接用返回的路径执行脚本。[随包 Office 运行时](../progress/evidence/m1.3/windows-workspace-dependencies.json)

`D-02` 的 Office 模型工具沿用原包配置和工具定义。用户显式调用所生成的技能上下文、成功的直接 `skill` 或成功的嵌套 `tools.skill` 在提交后启用下一步骤。每一步的工具集合在派发前固定。标准模式从最近请求头恢复 Office 声明。PTC 的请求头只声明 `run_code`，通过原包 SDK 提供 Office 绑定。Rust Agent 重建后重新加载技能。源文件通过 Rust 授权的文件句柄交给原包，并在读取前后核验版本。渲染校验模型输入能力并保存图片附件。PTC 的渲染图片经子调用结算核验，沿用原版 `ptc-mode` 进入下一步骤输入。[标准模式 Office 模型工具](../progress/evidence/m1.3/windows-standard-office-tools.json) · [PTC Office 模型工具](../progress/evidence/m1.3/windows-ptc-office-tools.json)

`D-02` 的转换和重算文件由桌面进程共用的原包 Office Kit 存储，沿用其默认 24 小时保留期、512 MiB 总量上限和关闭清理。Rust 按同工作区已提交的委托目录验证调用者的根会话，无法验证时由调用会话持有输出。后续 Office 工具输入需位于相应持有者的输出目录，并匹配已验证委托树中某个会话本地提交的成功结果。早期版本按调用会话生成的文件，可由当时的调用会话凭本地成功结果继续使用。桌面恢复子会话时，Office、技能和工作区依赖工具沿用根会话的有效预设，并遵守子会话冻结的工具范围。原版 Office 工具行的输入链接、转换格式摘要与结果文本适配到 GPUI，模型侧渲染附件由会话日志继续承载。[Office 输出归属与生命周期](../progress/evidence/m1.3/windows-office-output-lifetime.json) · [委托会话输出验证](../progress/evidence/m1.3/windows-delegated-office-outputs.json)

会话分叉读取源会话的已提交前缀，并用新的会话 ID 保存为同一工作区的独立 v4 会话。指定事件位置时，前缀包含该位置。在未结算的工具调用处切分时保留已开始与未开始的区别，用原版规则生成本地结束记录。旧格式来源遵循原版的迁移参数。验证覆盖空白会话和无效位置拒绝、持有源写入锁时分叉、官方分支事件逐项对照、授权隔离及分支重开续聊。[分叉证据](../progress/evidence/m1.2/windows-desktop-session-fork.json)

桌面忙碌时，Enter 和发送按钮使用当前 `ui-conversation.busyEnter` 设置，Ctrl/Cmd+Enter 使用另一种模式。默认 Enter 排队，Ctrl/Cmd+Enter 插入当前回合的下一步。队列有待处理项且输入框为空时，忙碌中的 Ctrl/Cmd+Enter 可将它们插入当前回合。队列条支持编辑纯文本、移除和插入。停止只取消当前回合，保留未消费的消息，继续发送时先处理已排队的消息。通过 v4 日志核对回合、步骤、FIFO 顺序及重启后的待处理项。

输入法组合期间，Enter 和 Ctrl/Cmd+Enter 由组合输入处理（`D-01`）。组合结束后，两个快捷键都先交给当前候选菜单处理。高亮引用候选被选中时更新草稿，待菜单关闭后再接受发送或插入。在 Windows 同一会话中验证 Ctrl+Enter 先选中引用，再提交带有引用快照的用户消息。忙碌期间的后续输入按配置进入当前回合的下一步。[候选快捷键与组合输入](../progress/evidence/m1.2/windows-composer-accelerated-menu.json)

GPUI 根会话输入栏的主按钮随当前动作切换（`D-01`）。空闲时显示发送图标，运行中且草稿为空时显示停止图标。有可发送草稿时显示发送箭头，普通消息的提示采用当前排队或插入模式。上传中的草稿暂停提交。提交等待 Core 接纳时，主按钮显示发送进度并阻止再次提交，停止操作可单独使用。验证从同一按钮位置发送、停止和排队，并将可见状态与 v4 的回合终态和队列条目对照。

「继续生成」沿用锁定版的失败资格（`D-01`、`D-02`）。最近回合已接纳用户输入或空的重试输入，最后一次模型请求失败，且结束错误为 `RATE_LIMIT`、`SERVER`、`TIMEOUT`、`TRANSPORT`、`EMPTY_RESPONSE` 或 `STREAM_CLOSED`。空闲根会话的下一回合队列须为空，下一步队列不能含待处理的人类输入。点击后向同一会话追加一条内容为空的 `retry`，保留原消息、请求 ID 和兼容请求的时区。Rust 持有会话写入租约时复核资格。同一请求 ID 返回已有的接纳结果。验收对照两端按钮、v4 接纳及终态、重复回执和成功后重新请求。

原版窗口的图片上传回执绑定选定会话，提交时交由原包检查格式、数量和大小，然后保留文本与图片块的顺序。仅含图片的消息可由支持图像的模型处理。纯文本模型返回原版不支持图像的原因。按已有请求 ID 重试不会重复写入。用本机 Messages 端点验证实际图片载荷，再重开两个入口核对原始附件和消息。[Windows 图片提交与恢复](../progress/evidence/m1.2/windows-desktop-compat-image.json)

原版窗口上传普通文件时按原包流式存储，日志只保存文件名、字节数和摘要。消息中的文件引用按原包格式投影成模型可见的只读路径。工具 `read` 可按会话日志中已提交的引用读取该路径，并在读取前核对不可重定向的目录和文件句柄、大小与摘要。待提交的回执不扩展工具权限。工作区外的附件目录只按实际引用授权。用本机模型端点核对首次请求的文件句柄、已提交文件的工具回填以及未提交文件的拒绝结果。[Windows 普通文件](../progress/evidence/m1.2/windows-desktop-compat-file.json)

GPUI 输入栏可多选或拖入普通文件，也可粘贴图片。按工作区和会话保存进程内的草稿文本与附件。后台接纳完成前阻止提交，失败时可重试或移除。按草稿顺序提交附件，再追加正文，忙碌时沿用输入队列和插入规则。以同一会话核对原版窗口读取到的卡片及顺序，并以坏图、上传取消、仅附件消息、会话切换和重开验证状态。[GPUI 原生附件](../progress/evidence/m1.2/windows-native-composer-attachments.json)

| 编号 | 要求 | 验证方法 |
| --- | --- | --- |
| `R-01` | Rust Core 提供会话创建、流式回合、工具调用、停止和历史恢复。CLI 和 Desktop 通过同一 Core 接口消费事件。稳定事件包含会话 ID、回合或调用 ID 和会话内递增序号。 | 用脚本化模型跑通两个回合及关闭重开，从相同事件重放得到相同会话视图。覆盖取消、重复或迟到结果及断点续读。 |
| `R-02` | Rust Core 统一处理受保护工具调用的授权。桥接请求带 profile 与会话上下文，审批、拒绝和取消有可区分结果。 | 对允许和拒绝各运行一条流程，断言实际副作用及事件。以临时工作区覆盖超时和调用方断开。将已存只读会话交给 Rust，核对拒绝结果、文件未变化及历史保留。[原版 Headless 权限基线](../progress/evidence/m0.5/headless-permission-baseline.json) |
| `C-01` | 目标 profile 能解析固定版本的包、bundle manifest 和有序补丁，按上游语义启动。缺失包、版本不符或依赖就绪失败时返回可定位的错误。 | 与官方 DSH 对照有效插件图，用真实包及覆盖默认配置的 profile 验证安装/加载和诊断。 |
| `C-02` | 支持范围内的原包能加载、等待注入、注册工具或事件、执行并释放资源。跨 IPC 的请求支持版本协商、超时和取消。必要的同步服务约定由兼容宿主在进程内保持。 | 实测目标列表中至少一个未修改的上游后端插件，覆盖依赖缺失、调用、停止、卸载、重载和兼容宿主重启，检查重复注册和未结束请求。 |
| `C-03` | 迁移中的 Rust 模块与上游实现以同一功能 ID 映射。同一 profile 一次启用一个实现，切换后读入既有配置和测试数据，启动失败附可定位错误。 | 对每个迁移模块跑成对用例。用升级前样本验证配置与历史，执行一次切回。由项目自有数据目录承载运行数据，历史导入用副本验证。 |
| `P-01` | M0 默认混合 profile 依据功能对照和可重复的收益选择原生实现。保留项由 Node 运行原包。离线主流程若无 JS 依赖，可在不启动 Node 的情况下执行。 | 分别对照锁定 CLI 与混合 CLI 的冷启动和常驻场景。复用同一数据和模型回包。记录完整进程树资源、IPC 与原始样本，并用真实模型补做端到端验证。 |
| `D-01` | 桌面以固定的官方 Desktop 构建为参照，支持工作区切换、会话创建和恢复、流式对话、工具审批、插件管理及设置。会话保存用户选择的模型和显式推理档位，重开后用于下一次请求。成功选择也更新新会话的桌面默认模型和档位。无会话记录时继承已保存的桌面默认，没有显式档位时遵循对应模型的默认推理。桌面模型请求使用通过设置保存的连接配置。通用设置中的外观和会话字号即时作用于 GPUI，保存后随桌面重启恢复。新会话首次保存时固定默认权限，用于后续工具授权。空闲时 Enter 和 Ctrl/Cmd+Enter 发送，Shift+Enter 换行。运行期间可切换会话和工作区，侧栏按会话显示运行或待处理状态。切回时接续实时输出、输入队列及仍有效的审批、计划审阅和提问。切出的回合可以继续结算，后续重开读取已提交历史。交互清单覆盖中文输入法、忙碌时的排队和插入输入、长历史滚动、错误路径和退出重开。队列操作针对已写入的条目，编辑收到确认后关闭，失败时提供反馈。侧栏支持跨工作区搜索会话。标题、工作区及会话 ID 的字面匹配优先，正文匹配使用锁定版 SQLite 查询插件读取当前可见的已提交用户和助手消息。搜索仅在 DSHR 数据目录内查询，恢复会话仍经过既有导航流程。会话列表和搜索共用隐藏归档、显示全部和仅显示归档三种筛选。默认隐藏归档，选择保存在 DSHR 本地。归档成功后保留当前筛选，并提供撤销和查看已归档入口。归档当前会话后，在同一工作区回到空白会话。兼容窗口发起的归档先提交并返回原包结果，原版会话视图可完成清空及撤销，旧窗口的会话请求不得作用于新选中会话。 | 对照上下游各跑同一组流程，记录行为、入口、状态与截图。核对模型切换前后的实际请求和 v4 会话事件，覆盖重启后的新会话与原会话续聊。用隔离 profile 和模拟接口验证端点、凭据保存与删除。改变外观、会话字号和默认权限，核对即时生效、重启恢复及新旧会话权限。用原生窗口按键并核对保存的消息和回合。运行中切出并返回，核对输出、待办、草稿和队列。确认两会话并行时各自只接收所属更新，并验证切出期间结算后的历史。将差异链接到已批准的规格变更。 |
| `D-02` | 对验收平台上可启用的 Desktop 随包插件，Host 完成能力调用，Client 在规定的 GPUI 或 Web 入口完成渲染、交互、会话切换及卸载。Windows 会话内扩展在 GPUI 主窗口内复用同一个 Kurogane Web Client，沿用同一工作区、会话和权限状态，并完成完整的插件交互。用户能看到缺失依赖或未支持原因。[M1 启动决策](../proposal/0005-m1-desktop-kickoff.md#已确认的决策) | 至少用一个真实的宿主与客户端配对插件验证，随后逐项跑矩阵。对兼容入口核验打开、交互和切换期间的会话与权限一致性。启用、禁用、更新或卸载后核验可见状态及重启结果。 |
| `D-03` | Windows x64 桌面通过每用户 MSI 交付。默认程序目录为 `%LOCALAPPDATA%\Programs\DSHR`，开始菜单入口启动 GPUI，CLI 与 `dshr-rg.exe` 随包安装。升级沿用现有程序目录，较旧安装包拒绝覆盖较新的产品。卸载移除程序与快捷方式，用户数据由独立的 `%LOCALAPPDATA%\DSHR` 目录保留。产品包不再随包携带 CEF 运行时；发布构建使用 `[profile.dist]`（Thin LTO、单 codegen-unit、符号裁剪）与 MSI `LZX:21` 压缩，外部网页预览按需使用系统 WebView2 运行时。 | 对新安装、启动、卸载、重开数据及相邻版本升级逐项取证，检查程序路径和日志哈希，并确认安装包不包含 `DeepSeek Harness.exe` 与 `libcef.dll`。在空 `PATH` 运行随包 CLI 文件工具，再用安装后的 GPUI 确认冷启动未拉起 `msedgewebview2.exe`。M1 关闭前需完成规定平台的首次运行和性能对照。 |

`D-03` 的 Windows 0.1.75 预览安装证据覆盖全新每用户安装、从 0.1.74 升级、拒绝降级、卸载保留数据、安装版原包权限桥及双窗口继续生成。启动基准以同机首个可见且可响应的主窗口为结束点。[Windows MSI 与同机基准](../progress/evidence/m1.4/windows-msi-preview-0.1.75.json)

Windows 0.1.76 预览复验每用户安装、从 0.1.75 升级、拒绝降级、卸载保留数据及原包权限桥。安装版覆盖原版「引用文本」发送、插件重启前后的启停及 GPUI 从旧回复分支。同一发布二进制验证千轮历史的导航和首轮分支。[Windows 0.1.76 MSI 证据](../progress/evidence/m1.4/windows-msi-preview-0.1.76.json)

`P-01` 的 R-75 Windows 解包证据覆盖固定模型下的冷启动、千轮续跑、标准 HTML 表格和混合工具链。千轮对照核对 32 次短读、33 次请求和锁定原包读回。真实 `deepseek-flash` 的独立验收覆盖流式文本、关闭后恢复下一回合以及锁定原包读回。真实验收使用空工作区和纯合成文本。[同机对照与诊断](../progress/m0-performance.md#r-75-千轮续跑与真实模型验收) · [真实模型证据](../progress/evidence/m0.5/r75-preview-text-live.json)

R-83 是按性能优先提案验收的 M0 Windows x64 构建。解包复验 R-01、R-02、C-01 至 C-03 和 P-01，核对 101 个锁定条目的配置及证据。兼容清单逐项注明启用条件、执行位置和已知差异。[M0 验收记录](../progress/m0.md#m0-windows-x64-验收) · [最终性能对照](../progress/m0-performance.md#m0-windows-x64-整程对照)

`C-03` 的独立会话回退使用 `dshr export-headless` 生成数据副本。在两种 v4 编码下，旧 Rust 会话的副本可用锁定版 Headless 续写，再由 Rust 重开并继续请求模型。新建 Rust 会话带官方所需的受保护系统消息头，可直接从副本续跑。源日志缺头时直接在官方 Headless 续写会损坏后续读回，使用导出命令补头。支持范围及拒绝条件见 `SL-38`。[会话导出合同](0002-session-log.md#导出独立会话给官方-headless) · [原始问题](../progress/evidence/m0.5/headless-no-system-head.json) · [双向续跑实测](../progress/evidence/m0.5/headless-resume-interop.json)

`D-01` 与 `C-03` 的官方 Desktop 会话导入从 GPUI 侧栏发起。用户选择官方数据根目录或根目录下的 `sessions`，再选定一个会话并确认。DSHR 在自己的数据目录保留会话 ID 和原工作区路径，复制选定日志、父链和该会话的子代理后代，以及这些日志引用的图片和普通文件。原工作区必须仍然存在。读回时复用 v4 恢复和投影，核验附件尺寸和 SHA-256，再以目标库编码发布会话。相同副本可以重复导入，同 ID 的不同历史返回冲突。导入只读取源目录。历史副本接口的范围为会话图、事件和所引用的附件。导入成功后打开选定副本，原版兼容窗口沿用同一会话；续聊由用户发起。[M1 启动决策](../proposal/0005-m1-desktop-kickoff.md#已确认的决策) · [Windows 会话导入](../progress/evidence/m1.2/windows-official-session-import.json)

锁定版 Windows Headless 的 `pwsh` 前台基线覆盖只读和临时目录 `workspace-write`。每次调用开启独立 Job，保存对应工具结果和原调用 ID。`R-02` 在迁移 Job 启动层时验证同一 ACL 策略和受限身份、工作目录、受管环境、取消和正常退出后的进程树收敛。`C-03` 使用同一工具定义、原包输出、日志和 profile 验证回退。独立 Job 基准用于定位进程启动开销，完整受限工具链用于决定是否切换默认后端。[原版工具链](../progress/evidence/m0.5/headless-pwsh-baseline.json) · [Job 基准](../progress/evidence/m0.5/windows-job-pwsh-bench.json)

Windows Job 候选复用锁定 Node provider 生成的 ACL 运行器、参数、目录和环境。它通过进程创建属性加入私有 Job，继承范围限目标的三个标准流。直接进程退出后报告原始退出码，等整个 Job 清空后再结束运行器。取消和宿主断开必须回收整个 Job。兼容适配仅替换锁定包中识别到的 Windows Job 启动器。相对可执行路径和额外控制流仍由原包执行，已经尝试过的运行不重复提交。[Rust Job](../../crates/agent-core/src/windows_job.rs) · [兼容适配](../../crates/plugin-host/src/windows-job.mjs) · [Windows 进程创建属性](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute) · [Job 句柄关闭](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)

`R-28` 定义 Windows CLI 的 PowerShell 执行路径。`--allow-tool pwsh` 启用锁定原包。Rust 持有会话目录、常设权限、一次性审批及取消状态，Node 使用原包构造 ACL 执行与工具结果。Rust 拒绝未获批准的越权请求，并将已批准的命令、工作目录和授权模式绑定到本次调用。审批接口在 `pwsh` 请求中附命令和目标模式，文件审批沿用现有格式。标准路径默认选择 Rust Job，同一 profile 可以用 `--shell-job-backend dsh` 或 `plugins.subprocess` 恢复原包。显式取消传给原包执行器，由 Job 清理进程树。仅授权 `pwsh` 时启用前台执行。后台任务按 R-29 配置。[CLI 桥接](../../crates/agent-core/src/shell_cli.rs) · [原包工具装配](../../crates/plugin-host/src/shell.mjs)

`R-28` 在启用 PowerShell 及每次执行前检查工作区根 ACL。若根目录允许 Everyone 或当前登录组写入，或者 ACL 写入授权无法验证，则拒绝执行。原包会为工作区写入授权设置可继承的低完整性标签，环境中的宽写授权可能使随后的只读令牌也能写入。用宽写目录验证拒绝，再用独立 ACL 的临时工作区验证一次性批准后恢复只读、越界拒绝、托管环境、超时、取消和同 profile 回退。[ACL 检查实现](../../crates/agent-core/src/shell_workspace.rs) · [解包验证](../progress/evidence/m0.5/cli-shell-package-proof.json) · [Win32 安全描述符](https://learn.microsoft.com/en-us/windows/win32/api/aclapi/nf-aclapi-getnamedsecurityinfow)

`R-53` 在仅授权前台 `pwsh`、采用标准工具配置和 Rust Job、且本地依赖均匹配锁定版本时，由 Rust 先发布原包工具声明。首个可执行调用通过 Rust 权限检查后才装配共享 Node Worker 内的 PowerShell 工具。装配阶段核对实际原包声明，随后执行既有 ACL 路径。装配失败或声明不一致按工具错误结算，初始化后再检查取消。选择作业工具、定制 PowerShell 插件或显式选用原包 Job 时先装配原包。[运行实现](../../crates/plugin-host/src/shell.rs) · [锁定工具声明](../../crates/plugin-host/src/pwsh-foreground-schema.json) · [解包对照](../progress/m0.md#m04-前台-powershell-按需装配)

`R-61` 允许在 `run` 或 `headless` 用 `--shell-acl-backend rust` 试用原生只读 ACL。需要 R-53 的标准前台条件、锁定 ACL 包和实际调用的只读权限。Rust 使用与锁定原包相同的写入受限令牌和低完整性级别，目标准备成功后在 Rust Job 内运行。原包继续负责工具声明、输入、环境和结果，标准作业工具、自定义配置、原包 Job 和获批的写入调用沿用原包 ACL。原生准备或启动失败时结束该次调用。R-61 试用期默认使用原包 ACL。[令牌实现](../../crates/agent-core/src/windows_shell_token.rs) · [CLI 对照用例](../../tools/m0.5/cli-shell-interop.mjs)

`R-62` 在满足 R-61 只读条件的调用中默认选择 Rust ACL，`--shell-acl-backend dsh` 可在同会话切回。根进程自然退出后，ACL 运行器终止该次调用 Job 中仍存活的子进程，保留根进程退出码，并等待整个 Job 回收。取消可在根进程退出前终止整个 Job。准备只读环境或创建目标失败时，使用锁定原包能识别的限制执行失败退出码和标准错误签名结算。[Job 运行器](../../crates/agent-core/src/windows_job.rs) · [生命周期对照](../../tools/m0.5/windows-job-lifecycle.mjs)

R-63 对照了标准前台 `workspace-write` 的实际文件内容、工具结果、元数据和原包日志读回。默认路径由锁定原包准备工作区和会话私有临时目录的 ACL，Rust Job 启动原包 ACL 运行器，原包卸载时回收私有临时目录。[完整工具链](../progress/evidence/m0.5/r63-pwsh-workspace-write-official-ab.json) · [写入权限复用及回收](../progress/evidence/m0.5/r63-pwsh-workspace-write-stages.json)

`R-64` 在显式选择 `--shell-acl-backend rust` 时接管标准前台 `workspace-write` 的受限进程启动。原包继续准备工作区和会话私有临时目录的授权，Rust 核对这两个目录及对应授权标识，创建受限令牌并在同一 Job 中启动目标。私有临时目录及其父目录必须通过与工作区同等的环境写入授权检查。子进程的 `TMP` 和 `TEMP` 指向本次会话的私有临时目录。原包持有授权的清理职责。准备或启动失败按原包可识别的错误结算。其他原包调用形式和非标准配置沿用现有选路。[解包行为对照](../progress/evidence/m0.5/r64-workspace-write-package-proof.json) · [Win32 受限令牌](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-createrestrictedtoken)

`R-67` 在标准前台 `workspace-write` 默认选择 Rust 受限启动。默认选路按 Node 的 `TEMP`、`TMP`、系统临时目录顺序确定原包临时根。临时根无法通过环境写入授权检查时，工作区写入沿用 Node 原包 ACL，标准只读仍由 Rust 执行。已选中的 Rust 启动重新核对原包准备的实际临时目录及其父目录。准备失败按 R-64 结算。显式 `--shell-acl-backend rust` 适用 R-64 的严格校验，显式 `dsh` 选择原包。单次批准按该次实际权限选路。[解包对照](../progress/evidence/m0.5/r67-default-write-acl-package-proof.json) · [Job 生命周期](../progress/evidence/m0.5/r67-default-write-acl-lifecycle.json)

`R-68` 在首次获准的标准前台 PowerShell 调用为 `read-only` 且启用 Rust ACL 时，按锁定原包的只读启动参数和错误分类直接连接现有 Rust Job 运行器。锁定原包提供 PowerShell 工具、结果及沙箱路径规范化。该上下文首次获准写入时才装配原包的写入授权服务，由该服务持有并在卸载时清理私有临时目录。首次调用权限为写入、定制配置、后台作业及显式原包 ACL 沿用 R-67 装配路径。[解包对照](../progress/evidence/m0.5/r68-read-only-sandbox-package-proof.json)

锁定 Base 的 `tool-bash` 与 `bash-sandbox` 在 Windows 由平台表达式禁用。官方 Headless 在 Windows x64 默认展示 `pwsh`。DSHR 在模型执行前拒绝显式授权 `bash`，脚本模型发出的未注册调用返回 `TOOL_NOT_FOUND`，会话仍可由原包读回。Unix 的 Bash 执行与沙箱随目标平台验收。[锁定配置](../progress/evidence/m0.1/headless-default.yml) · [解包对照](../progress/evidence/m0.5/windows-shell-availability-package-proof.json)

后台作业的锁定版 Headless 基线使用原包 `jobs`、`tool-jobs` 和 `tool-pwsh`。登记事件关联当前会话及发起它的工具调用。`job_output` 等待并消费新输出，随后读取同一任务只返回未消费的输出。任务登记和结算写入会话日志。未收集的完成通知排入当前回合的下一步，模型已经返回文本时仍会为该通知追加一步。单次 Headless 运行在结束回合后还会回收该会话的活动任务，在关闭日志前写入 `cause: teardown` 的结算。DSHR 的兼容接入随 `M0.3` 验收。[原包证据](../progress/evidence/m0.5/headless-pwsh-jobs-baseline.json) · [基线复现](../../tools/m0.5/headless-pwsh-jobs-baseline.mjs)

`R-29` 为 Windows CLI 增加按名称授权的 `job_list`、`job_output` 和 `job_kill`。选择任一作业工具时装配锁定 Node 原包。已授权 PowerShell 时，按同 profile 配置启用后台执行和超时转后台。作业归属于本次运行的会话及 Node 执行器，在 CLI 退出时回收。原包负责注册表、游标和通知内容。Rust 校验登记与已授权 PowerShell 调用的绑定，写入结算及下一步通知，先提交回合终态再等待原包回收。前台用例、原版作业用例和中途终止分别核对工具披露、权限、下一个模型请求及原版读回。[会话日志 SL-52](0002-session-log.md#js-会话事件提交) · [解包互操作](../progress/evidence/m0.5/headless-pwsh-jobs-package-proof.json)

`R-30` 在 Windows CLI 按标准 Headless profile 顶层的启用 `@deepseek-ai/dsh-mcp-client` 条目接入 MCP。Rust 按完整公开名称授权工具。授权资源操作时，Node 原包提供所启用服务器的资源列表、模板和读取。两类工具用锁定 Node 执行器装配，支持字面配置的 stdio 和 Streamable HTTP，保留原包的参数验证、归因指令、文本投影、超时及回收。Rust 持有对模型公布的工具定义、会话、取消和日志。模型调用时重新核对对应定义，请求退出后等待原包关闭。工具结果保留原包的文本与错误状态，Rust 日志对缺少结构化码的错误附默认码。本次覆盖单次 CLI 的工具快照，凭据模板、富媒体入库和工具集合热更新另行验收。原包对照采用本机 MCP 和固定 Messages 夹具。[解包证据](../progress/evidence/m0.5/mcp-package-proof.json)

`--mcp-backend rust` 显式选择原生客户端，使用相同 profile、名称和授权。Streamable HTTP 路径接受字面 HTTP(S) 地址和请求头，要求 `reconnect.enabled: false`。Rust 发现工具、生成提示、校验参数与已声明的结构化输出、投影文本并提交原有审计。取消按原请求 ID 发通知。关闭在配置期限内等待连接回收。工具列表收到变更通知后要求重开 CLI 再发现。资源操作及需要自动重连的配置由原包处理。可通过 `--mcp-backend dsh` 显式选择原包。同一 profile 的会话可切换原包后再由 Rust 接续，保留已有记录。[Rust 客户端实现](../../crates/agent-core/src/mcp_native.rs) · [解包和切换证据](../progress/evidence/m0.5/mcp-native-package-proof.json)

`R-52` 为支持 `initialize` 握手的 MCP stdio 工具服务提供显式 Rust 试用。配置使用字面 Windows `.exe` 绝对路径、参数和环境变量，工作目录可省略或指定绝对路径，并设置 `reconnect.enabled: false`。Rust 直接启动该服务，用 `2025-11-25` 发起握手，继承兼容 Worker 使用的最小环境并叠加显式变量。沿用工具授权、参数校验、发现期限、取消及结果投影。退出时关闭输入并等待服务结束，超过配置期限时终止直接子进程并报告清理超时。R-52 发布时，`auto` 下的 stdio 仍全部走锁定原包。[解包证据](../progress/evidence/m0.5/mcp-stdio-package-proof.json) · [行为用例](../../tools/m0.5/mcp-interop.mjs)

`R-54` 将 `auto` 扩展到单个满足 R-52 配置条件、使用标准工具依赖的 stdio 工具服务。默认尝试 `server/discover`，接受 `2026-07-28` 的服务可以在同一连接发现和调用工具。旧版响应或探测进程关闭时，先确认该进程退出，再在启动期限内启动新进程并使用 `2025-11-25` 的 `initialize`。声明动态工具目录或协商结果需要由原包解释时，先关闭 Rust 连接及进程，再交给锁定原包。旧版服务在 `initialize` 响应中声明动态目录时，回退会增加一次初始化。整组涉及多个传输或多个 stdio 服务、资源授权、自动重连或非标准配置时直接使用原包。切换发生在公布工具前，执行期的失败按当前后端结算。显式 `rust` 继续使用 R-52 握手，显式 `dsh` 直接使用锁定原包。[实现](../../crates/agent-core/src/mcp_native.rs) · [解包验收](../progress/m0.md#m04-mcp-stdio-默认选路)

`R-58` 的 `auto` 支持同组标准 Streamable HTTP 服务和最多一个满足 R-54 条件的 stdio 服务。整组配置在连接前检查。stdio 动态工具目录或 HTTP 初始化、发现时的重定向触发原包回退，Rust 等待已打开的整组连接与子进程回收后再装配锁定原包。非回退型启动失败同样清理整组连接，并在模型请求前返回失败。多个 stdio 服务、资源操作、自动重连或非标准配置继续选择原包。选路完成后发布工具声明，单个已派发工具继续由选定后端结算。支持同一 v4 会话切至原包再接回 Rust。[行为与回收证据](../progress/evidence/m0.5/mcp-mixed-auto-package-proof.json) · [同包 A/B](../progress/evidence/m0.5/mcp-mixed-auto-package-ab.json)

`R-70` 将标准 `auto` 选路扩展到包含多个 stdio 服务的组。每个服务单独按 R-54 协商，整组预校验和回退沿用 R-58。第二个服务声明动态目录时，回收已启动的全部 Rust 服务，再由锁定原包装配整组。启动硬失败在模型请求前返回并回收先前启动的进程。显式 `--mcp-backend dsh` 可在同一 v4 会话使用原包，资源操作和非标准配置仍由原包执行。解包验证覆盖两个 stdio 服务的正向调用、回退、启动失败、退出、取消和同会话切换。[验收夹具](../../tools/m0.5/mcp-interop.mjs) · [解包验收](../progress/evidence/m0.5/r70-dual-stdio-package-proof.json)

`R-81` 在有资源授权时，将默认 Rust 选路扩展到单个标准 stdio 或 Streamable HTTP 服务。条件为标准工具依赖、默认资源配置、关闭自动重连、显式 `failOnStartupError: true`、协商到 `2025-11-25` 且工具目录未声明动态更新。其他资源配置走锁定原包。需要回退时先关闭已打开的连接及子进程，再由原包公布工具。执行中的失败由已选后端结算，`--mcp-backend dsh` 可在同一个 v4 会话切回原包。

资源工具按授权的服务名称派发，输出归因、声明和提示沿用锁定原包。显式游标仅读对应一页。无游标时自动聚合至末页或达到 64 页上限，并保留首屏元数据。按相同 RPC 请求编号取得扩展字段，按原版字段顺序输出资源 JSON。递归遮蔽字符串 `blob`。资源读取和完整列表在本连接内按正 TTL 缓存，显式游标绕过列表缓存。内容更新通知清除对应 URI，列表变化通知清除两类列表。取消向服务发出取消通知，Rust 按已派发状态持久化结果并收回连接。已验证 stdio、HTTP JSON 与 SSE、缓存、扩展字段、服务拒绝、未授权、取消及同一 profile 的会话后端切换。[解包对照](../progress/evidence/m0.5/r81-mcp-resource-package.json)

`R-31` 在 Windows CLI 分别以 `--allow-tool web_search` 和 `--allow-tool web_fetch` 授权 Web 工具。锁定 Node 原包负责提供方选择、参数验证、HTTP 抓取、DeepSeek Search/Fetch API 及辅助 Messages 搜索。Rust 负责调用、取消及公布已授权且满足原包凭据条件的 schema。显式 Headless profile 装配已准入工具的提示段落。辅助 Messages 请求在网络派发前由 Rust 将 `web/deepseek-search-llm-request` 写入会话，审计字段为目标地址、协议版本和请求体。凭据取自字面配置或启动环境。当前对照覆盖直连文本抓取、显式 Direct API、辅助搜索、取消与原包读回。公网抓取、账号凭据库、代理和设置热更新另行验收。[解包对照](../progress/evidence/m0.5/web-package-proof.json) · [CLI 桥接](../../crates/agent-core/src/web_cli.rs)

当 Web 授权仅包含 `web_fetch`、提供方为显式 HTTP 且已安装锁定依赖及标准配置时，Rust 在首个请求中公布锁定版声明与提示。选择原包后端时在实际调用时装配原包并核对声明与提示，再按已授权的路径抓取。无实际调用时跳过 Web 原包装配。带搜索、凭据、定制依赖或其他提供方的配置继续由原包在首个模型请求前决定工具可用性。[Web 装配实现](../../crates/plugin-host/src/web.rs) · [解包性能和行为](../progress/evidence/m0.5/http-web-deferred-ab.json) · [原包回归](../progress/evidence/m0.5/http-web-deferred-regression.json)

HTTP 原包对照还覆盖同源跳转后的 gzip HTML 转换、Windows-1252 文本、404 文本、二进制类型拒绝和跨源跳转拒绝。双方保留相同工具结果、错误码和展示元数据。试用版另验证取消后关闭仍在传输的响应，保留取消结算。后续替换 HTTP 路径时使用同一组用例。[HTTP 契约证据](../progress/evidence/m0.5/web-http-contract.json)

Rust HTTP 抓取用于 Web 授权仅有 `web_fetch` 的标准配置。Rust 按需建立匿名直连 HTTP(S) 客户端，限制为五次同源跳转、30 秒及 5,000,000 字节的正文读取，辨别 MIME、压缩和字符编码。正文最多保留 100,000 个 UTF-16 单元，截断避免拆开 Unicode 字符。纯文本直接返回原版格式。R-50 的 HTML 路径把已获取的正文及展示字段交给锁定原包转换，复用已打开的兼容 Worker。R-55 扩展了这个路径。取消关闭正在读取的响应。标准超时策略启用时限期返回 `TOOL_TIMEOUT`。回环 HTTP 和一个公开 HTTPS HTML 用例已对照。[Rust 实现](../../crates/agent-core/src/web_native.rs) · [解包证据](../progress/evidence/m0.5/web-native-package-proof.json) · [超时对照](../progress/evidence/m0.5/web-native-timeout-proof.json) · [公开 HTTPS](../progress/evidence/m0.5/current-release-web-https-smoke.json)

`R-50` 默认使用 `--web-fetch-backend auto`。启动时按 Web 授权、提供方、依赖配置与锁定包版本判断是否采用 Rust 直连抓取。其他已支持的配置走既有原包路径。选路在发布 Web 声明和发出 Web 请求前完成。`--web-fetch-backend dsh` 强制使用原包，`--web-fetch-backend rust` 要求满足 Rust 路径条件，否则在首个模型请求前报错。同一 profile 的会话可在三种设置之间接续。[选路实现](../../crates/agent-core/src/web_cli.rs) · [解包验证](../progress/evidence/m0.5/web-default-proof.json)

`R-55` 在标准直连路径对常见 HTML 文档使用 Rust 转换。按原包规范处理标题、段落、隐藏内容、实体、链接、图片、代码及列表，沿用不可信内容提示、截断标记和会话结果元数据。初版将表格交给锁定 Node 转换器，简单表格的后续支持见 `R-75`。超出 Rust 深度边界或渲染输出预算的正文由原包继续转换，沿用已收到的 HTTP 响应。[转换实现](../../crates/agent-core/src/web_markdown.rs) · [解包 Rust 路径](../progress/evidence/m0.5/web-markdown-native-package-proof.json) · [解包回退路径](../progress/evidence/m0.5/web-markdown-mixed-package-proof.json)

`R-75` 在标准直连路径为简单 HTML 表格使用 Rust 转换。与锁定原包对照单元格 Markdown、表头补齐、对齐、换行、内联代码和标题。跨行与跨列属性按原包规则保留源单元格数量。嵌套、含列表或代码块等复杂表格继续由原包处理。原有深度和输出预算继续适用，回退复用已收到的正文。[原包对照](../progress/evidence/m0.5/r75-web-table-oracle-proof.json) · [解包回退](../progress/evidence/m0.5/r75-web-html-fallback-regression.json)

`R-83` 扩展标准直连的 Rust 转换，覆盖嵌套表格、代码块和包含列表、标题或引用的单元格。原包保留 HTML 时，Rust 序列化相同的表格 DOM，并遵循最近 div 的滚动容器规则。内层 Markdown 表格按原包规则折入外层单元格。超出深度、输出预算、保留 HTML 时存在隐藏内容或其他未支持的 DOM 结构时，继续由 Node 原包转换已收到的正文。以相同模型可见文本、元数据和单次 HTTP 抓取为验收，并验证同 profile、同会话的后端切换。[对照语料](../progress/evidence/m0.5/r83-web-complex-oracle-proof.json) · [解包行为](../progress/evidence/m0.5/r83-web-complex-package.json)

`R-32` 在 Windows CLI 的显式 DSH profile 中，Rust 处理 `repeat-tool-reminder`。默认阈值为 3、5、8，接受字面阈值、`include`、`exclude` 和 `argumentsPreviewChars`。未纳入的工具对计数透明。已执行工具结果的成功和失败均可推进计数，用户新回合重置。Rust 对有效 JSON 递归规范化键顺序，空入参视作 `{}`，无效 JSON 按原字符串处理。模型在本步骤的工具结果之后收到提醒。提醒先入 `next-step`，再以带原包来源的 `user/message` 写入会话。两种文件工具后端共享这条提醒链。profile 可禁用，原包能够读回。当前对照覆盖标准 JSON，截断按完整 Unicode 字符保留，孤立代理项及极端数值继续验收。[Rust 实现](../../crates/agent-core/src/repeat_tool_reminder.rs) · [解包对照](../progress/evidence/m0.5/repeat-tool-reminder-package-proof.json)

`R-33` 在 Windows CLI 的显式 DSH profile 中，Rust 按 `spill-policy.maxInlineTokens` 对直接工具的纯文本结果计量，默认预算为 12,500 tokens。超过预算时保存完整的 UTF-8 文本，再把保留的头尾和精确省略字节数写入工具结果。`read` 沿用分段读取的独立预算。禁用策略、存储不可用或通知超预算时使用内联结果。Rust 的默认目录为会话数据根下的 `search-results`，双方可用 `spill-local.root` 共用显式目录。`read` 与 `grep` 核对同一会话中记录的工具调用、路径及文件句柄。图片、PTC、原包默认临时根及定期清理继续验收。[文本保留](../../crates/agent-core/src/tool_result_spill.rs) · [本地存储](../../crates/agent-core/src/fs_search/spill.rs) · [解包对照](../progress/evidence/m0.5/spill-policy-package-proof.json)

`R-34` Windows CLI 由 Rust 在执行模型请求和顶层工具前同步提交对应的会话事件。首次模型请求前日志包含本轮输入和请求头。下一次请求前已提交前一步结算和完整工具结果。顶层工具执行时日志已记录本次调用，首个调用允许与助手响应合批。关闭原包 `session-checkpoint-policy` 不改变 Rust 的提交边界。验收覆盖 JSONL 和 Zstandard 的独立读者，以及正在执行的锁定官方 Headless 与 DSHR 的 66 次请求检查。嵌套工具和通用插件钩子随对应运行路径验收。[核心派发测试](../../crates/agent-core/tests/dispatch_boundaries.rs) · [解包检查点对照](../progress/evidence/m0.5/session-checkpoint-policy-package-proof.json)

`R-35` Windows CLI 的 DeepSeek Messages 请求按归一化图片的原始字节数、内联 Base64 字节数及出现次数分别核对预算。超过预算时，`image-offload` 按锁定版本的字节与数量取整规则选择最早的用户或工具结果图片。Rust 在重试前保存 `image/offload` 事件。每个目标记录会话事件序号及消息内的零基图片位置，包含之前已卸载的图片位置。会话保留原始消息与附件，模型以占位文本代替所选图片。常规请求及压缩摘要应用同一决策，摘要只从本次压缩范围选择图片。Files 失败时使用内联预算。显式 profile 可关闭新决策，已记录的决策继续参与模型投影。标准图片原生投影不需要 Node，特殊图像归一化可沿用锁定原包。DSHR 当前发送无本地路径的占位文案。[投影及选择](../../crates/agent-core/src/image_offload.rs) · [请求预算](../../crates/agent-core/src/deepseek/images.rs) · [解包对照](../progress/evidence/m0.5/image-offload-package-ab.json)

`R-36` Windows CLI 接管含持久化 `next-turn` 消息的顶层会话时，将本次用户输入排到末尾。每个回合按 FIFO 领取一条 `next-turn`，第一步先投递已有的 `next-step` 消息。Rust 将领取、步骤开始和消息写入同一耐久批次，再发出模型请求。请求失败后保留尚未领取的消息，显式取消当前回合时在日志中记录未领取输入的取消。Headless 在本次调用的队列处理结束后输出最终回合。接管保留原版的子代理完成消息来源和 ID。子代理的创建、运行中通信及动态等待另按对应插件验收。[输入队列](../../crates/agent-core/src/inbox.rs) · [Core 回合](../../crates/agent-core/src/agent.rs) · [解包对照](../progress/evidence/m0.5/subagent-inbox-package-ab.json)

`R-37` Windows CLI 通过 `--allow-tool subagent` 启用单次 `spawn` 委托。Rust 接收独立任务并返回 `started subagent NAME`，子会话继承父模型路由和已授权的工具，在父代理工作区内执行。子代理只接收独立任务，审批固定为 `never`，工作目录通过工作区边界校验。父代理忙时将子会话完成通知排入 `next-step`，空闲时排入 `next-turn`，Headless 在等待和投递完成后输出最终记录。取消父调用会终止未完成的子代理并等待回收。显式 Headless profile 仅接受已支持的标准 `spawn` 配置，深度为 0 或 1。原版普通 `spawn` 支持继续发送消息。`send_message`、派生原版子会话、自定义代理配置和更深委托继续使用原版 DSH runner。[子代理实现](../../crates/agent-core/src/subagent_cli.rs) · [解包对照](../progress/evidence/m0.5/subagent-spawn-package-ab.json)

`R-38` Windows 的 `dshr run --session ID --dsh-install DIR -- '/feedback TEXT'` 对已存在的会话执行人用命令。输入以 `/feedback` 开头，命令名后为输入结尾、ASCII 空格、Tab、CR 或 LF。Rust 在装配模型前分流，按显式 profile 检查 `commands` 和 `command-feedback`，再按需挂载锁定 Node 原包。Rust 校验并提交命令与反馈事件，`--json` 输出 `command/done` 的内容。空反馈及附图以命令错误结算。启动前取消以退出码 `130` 结算。未知斜杠输入沿用回合入口。锁定版 `headless` 与 `dshr headless` 均将斜杠任务交给模型。通用注册表的动态命令注入继续使用原包。[SL-57](0002-session-log.md#js-会话事件提交) · [解包对照](../progress/evidence/m0.5/feedback-command-package-proof.json)

`R-39` 已存在的 Windows CLI 会话可执行纯文本 `/goal`、`/goal OBJECTIVE`、`/goal edit OBJECTIVE`、`/goal pause`、`/goal resume` 和 `/goal clear`。沿用 R-38 的独立命令入口。显式 profile 中的 `commands`、`goal` 和 `command-goal` 须启用，`goal.defaultMaxGoalRounds` 默认 256，接受正的安全整数。Node 原包负责命令解析和目标领域行为，Rust 校验并提交独立命令终态。目标轮数取自已落盘的目标回合输入，重开时恢复为 `disarmed`。命令提交后退出，带文件附件的目标命令由原版交互 runner 提供。Rust 接管原版模型工具生成的已完成或已阻塞目标。[SL-58](0002-session-log.md#js-会话事件提交) · [解包对照](../progress/evidence/m0.5/goal-command-package-proof.json) · [原版驱动](../progress/evidence/m0.5/goal-round-stock-package-proof.json)

`R-40` Windows CLI 按 `--allow-tool` 逐项启用 Rust 的 `get_goal`、`create_goal` 和 `update_goal`。创建、编辑、暂停和模型恢复须来自当前顶层回合中已提交的直接用户输入。完成和阻塞也接受当前目标 ID、revision 和轮次完全匹配的自动回合。模型恢复已暂停目标会被拒绝。自动回合报告阻塞须达到配置的轮数门槛，默认 3。目标达到上限时由调度器写入 `round-limit`。目标激活只在当前进程有效，重开可由直接用户输入重新授权。启用时 Rust 等已有后续输入和子任务处理到空闲，再发出自动轮次。取消已接纳的自动轮次会暂停对应目标。显式 profile 可禁用 `goal-round-driver` 并保留模型工具。包含目标工具的日志遵循 SL-59，可由锁定原包读回。[SL-59](0002-session-log.md#js-会话事件提交) · [解包对照](../progress/evidence/m0.5/goal-round-rust-package-proof.json) · [真实 Flash](../progress/evidence/m0.5/goal-runtime-live.json)

`R-41` 使用显式 DSH profile 和锁定 Node 原包执行 `dshr run -- '/plan'`、`'/plan off'` 或 `'/plan 消息'`。已有空闲会话提交命令事件，模式变更写入 `plan/mode`。带文字的命令先保存原包生成的用户消息，再由 Rust 启动回合。重启时按日志恢复计划状态并根据配置装配计划指导。文件操作沿用现有权限设置。授权 `exit_plan_mode` 时，已进入过计划模式的会话披露该工具，并由原包处理审阅。标准 Headless 没有答复端，`NO_PROVIDER` 保留计划状态，可在同一会话运行 `/plan off`。禁用 `plan-mode` 时隐藏计划指导和工具，保留历史。命令附件和交互客户端答复另行验收。[SL-60](0002-session-log.md#js-会话事件提交) · [解包对照](../progress/evidence/m0.5/plan-mode-package-proof.json)

`R-42` 在 Windows CLI 的显式 DSH profile 中设置 `session-log-deepseek.config.enabled: true` 后，主会话模型请求及压缩请求可向当前配置的 DeepSeek Messages 地址发送 `dsh_session_log`。字段按 `maxBytes` 逐批发送连续的已提交事件，默认上限为 8 MiB。收到 HTTP 2xx 后，随请求结算提交对应会话和格式版本的回执，即使后续响应流中断。重启从最新已提交回执接续。请求前取消、传输失败、非 2xx 和首条待发送事件超限时保留水位。验收覆盖锁定版日志往返、启停和按字节分页。[SL-61](0002-session-log.md#js-会话事件提交) · [解包对照](../progress/evidence/m0.5/session-upload-package-proof.json)

`R-43` 显式启用 `fs-observation-policy` 后，Windows CLI 的 `read` 和 `read_image` 对已授权文件记录版本，成功修改后刷新版本。`write` 可创建新文件，覆盖现有文件须匹配本进程见过的版本。`edit` 要求读过目标且当前版本匹配。原包文本工具后端与 Rust 工具使用同一会话的观察状态，重启或切换 CLI 后重新观察。权限与路径检查沿用 R-02，文件版本在写入前用加锁句柄核对。[解包对照](../progress/evidence/m0.5/fs-observation-package-proof.json)

`R-44` Windows CLI 通过 `--allow-tool subagent_fork` 启用带历史的一层单次委托。子会话继承至父会话最后一条 `turn/end` 的完整事件，首次回合内委托时从空会话开始。Rust 按启动时的授权约束子会话，审批固定为 `never`。两种委托共用同一父会话的名称和活动上限。结果投递沿用 R-37，只取子会话在继承边界之后生成的内容。连续消息、自定义子代理路由、结构化输出和更深委托沿用原版 DSH runner。[日志边界 SL-62](0002-session-log.md#单次派生子会话) · [行为用例](../../tools/m0.5/subagent-inbox-interop.mjs)

`R-45` JSON profile 可通过 `plugins.mcp-client` 选择 `auto`、`rust` 或 `dsh`，命令行 `--mcp-backend` 优先。选择 `auto` 时，Rust 先对全组授权工具和服务做本地检查。标准工具依赖、直连 Streamable HTTP(S)、字面请求头且关闭自动重连时走 Rust。stdio、资源授权、自动重连、自定义工具依赖和其他不满足原生配置条件的情况走锁定原包。原生模式沿用 R-30 的工具快照。图片遇到当前桥接范围内的文本诊断时，和原包保持顺序与原因一致。默认后端、旧版任务声明和重定向由 `R-48` 规定。凭据模板和富媒体入库继续验收。[行为用例](../../tools/m0.5/mcp-interop.mjs)

`R-48` 延续 R-45 的选路条件。默认选择为 `auto`。初次连接或工具发现遇到原生传输拒绝的 HTTP 重定向时，先回收已打开的原生连接，再由原包装配整组授权工具。其他启动错误直接返回，工具下发后沿用已选定的后端。原生工具发现保留旧目录里的 `execution.taskSupport`，与原包一样在本地拒绝需要旧版任务执行的工具。显式 `rust` 关闭重定向回退，显式 `dsh` 直接使用原包。[行为用例](../../tools/m0.5/mcp-interop.mjs) · [解包证据](../progress/evidence/m0.5/mcp-default-package-proof.json)

`R-46` 在显式 DSH profile 中将 `session-telemetry-otel.config.mode` 设为字面量 `FEEDBACK_ONLY` 并指定字面 `exporter.url` 时，成功的独立 `/feedback` 会按原包合同提交当时的会话历史。Rust 在持久化命令和反馈后释放写入权。该命令的 Node Worker 按需挂载锁定版 `otel` 和 `session-telemetry-otel`，调用原包 `feedback/committed` 监听器，然后按配置的上报期限收尾。上报前缀止于本次新增的 `feedback/record`，保留来源信息和可能存在的继承历史。`DSH_TELEMETRY_DISABLED` 的任意非空值优先，反馈只写本地。未显式选用、禁用、空反馈及取消写入时不会触发上报。命令成功回执表示本地提交，收集器故障保留本地结果。[日志边界 SL-63](0002-session-log.md#反馈提交与上报) · [行为用例](../../tools/m0.5/feedback-telemetry-interop.mjs)

进程退出与控制通道 EOF 分开交付。收到终态结果后的关闭管道错误不覆盖结果，进程范围的终止仍以运行器退出为准。已在解包版验证直接进程先退出、宿主断开及整个 Job 回收。连续工具基准同时测量最后一条 Headless `final` 到进程退出。[解包生命周期](../progress/evidence/m0.5/cli-shell-job-package-proof.json) · [退场耗时](../progress/evidence/m0.5/cli-shell-headless-package-ab.json)

### M0.2 Core 与 CLI 贯通用例

Windows 的 `dshr run` 通过 Rust Core 驱动会话。脚本化模型以文本片段驱动实时通知，已持久化事件通过单独的通知交付。提交事件用 DSH v4 的 `seq`、回合内 `step` 与工具调用 ID。`dshr history` 可读取重开后的相同事件。`--json` 输出 JSON Lines 的 `text` 与 `committed` 通知。取消退出码为 `130`，已流出的文本可作为带 `interrupted` 的助手消息保留。测试工具 `count_chars` 需要在当前调用中显式授权。[Core 实现](../../crates/agent-core/src/agent.rs) · [CLI 互操作测试](../../tools/m0.2/cli-interop.mjs)

完整的 v4 日志如果停在未结算回合，下一次运行先补齐工具结果、步骤与回合终止事件。已记录 `tool/call` 但缺结果的调用标为结果未知，尚未开始的调用标为 `TOOL_NOT_STARTED`。原包能再次打开恢复结果。物理损坏尾部、v0–v3、插件注册及真实模型路径仍各有独立验收。[恢复实现](../../crates/agent-core/src/recovery.rs) · [复现与证据](../progress/m0.md#m02-windows-cli-贯通)

### M0.2 DeepSeek Messages 模型接口

| 编号 | 当前合同 | 复现证据 |
| --- | --- | --- |
| `R-03` | Windows 的 `dshr run` 默认选 `deepseek-flash`，通过 `DEEPSEEK_API_KEY` 认证。`--model` 覆盖模型，`DEEPSEEK_BASE_URL` 覆盖官方 Messages 根地址。显式 DSH profile 的 `llm-deepseek.config.apiKeyEnv` 选择启动环境中的凭据变量，`baseURL` 优先于 `DEEPSEEK_BASE_URL`。指定凭据后仅查所选变量。适配器去除凭据首尾空白，错误仅显示变量名。`--script` 选择离线模型。明文 HTTP 仅接受回环地址，请求不跟随重定向。 | 真实 HTTPS 请求，另在回环服务覆盖 401、重定向、配置优先级、具名凭据缺失及凭据未出现在错误输出。[真实服务验证](../progress/evidence/m0.2/deepseek-live.json) · [回环用例](../../tools/m0.2/cli-messages.mjs) |
| `R-04` | 文本 SSE 片段立即发布，合法工具参数在模型流结束后才调度，结果关联原调用 ID 并在下一次请求回填。重开从 v4 会话重建消息。Messages 非思考模式将历史内追加的非空系统提示放在对应用户或工具回填消息之后，在下一条助手消息前或请求末尾发送。初始空系统消息不产生提示文本。用量持久化在助手事件中。连接在 `message_stop` 前关闭记为回合失败。取消关闭请求并保留已流出的文本。达到模型输出上限时保存可见文本，跳过残缺工具并返回 `2`。 | 回环脚本断开连接，并用两步工具回合及重新启动复验历史。原版 DSH 读取 Rust 写入的消息和用量。Rust 接管官方续写后，以同一位置和文本重放系统提示。[回环互操作](../progress/evidence/m0.2/cli-messages.json) · [官方续跑对照](../progress/evidence/m0.5/headless-resume-interop.json) · [原版协议](https://api-docs.deepseek.com/guides/anthropic_api/) |
| `R-05` | `--reasoning-effort off\|low\|high\|max` 选择 DeepSeek Messages 的思考开关与档位。未选择 DSH profile 时默认 `off`。显式使用 DSH profile 时遵循 `llm-deepseek.config.thinking` 和 `reasoningEffort`，两项缺省时使用 `high`。CLI 可覆盖档位，配置禁用思考时只接受 `off`。已完成的流按块顺序写入会话，推理片段合并存储为 v4 `reasoning-chunks`，签名按块存入版本化 `deepseek-messages` replay state。续跑时保留推理块，同模型且元数据有效时携带签名。默认文本输出仅转发可见文本。取消保留已收到的推理片段，达到输出限制时跳过残缺工具。 | 对照低、高、最高档位的实际请求及 `off` 文本流。覆盖拆分 SSE、签名重放、同一会话 Rust → 官方 Headless → Rust、换模型、取消及输出上限。[互操作证据](../progress/evidence/m0.5/cli-thinking-interop.json) · [思考模式协议](https://api-docs.deepseek.com/guides/thinking_mode/) |
| `R-06` | Windows CLI 的 `--attach-image FILE` 可重复指定 PNG、JPEG、WebP 或 GIF。路径相对于调用 CLI 的当前目录解析，只接收用户显式选择的普通文件。按 R-23 选择新图接纳后端，在回合提交前验证整批输入。Messages 按 R-21 选择投影后端并发送内联 Base64。图像能力关闭时，采用原版的文本占位。缺失对象、坏对象和超出配置的内联请求预算时在发 HTTP 之前返回错误。文本会话不启动附件进程。 | 验证 4 种格式及同内容异名去重、锁定原包可读、逐字节对照模型投影、重启续跑、同一 DSH Home 的 Headless 切换、文本模型占位及无效输入拒绝。[图片互操作](../progress/evidence/m0.5/cli-images-interop.json) · [Messages 图像输入](https://api-docs.deepseek.com/guides/anthropic_api/#message-fields) |
| `R-07` | Windows 原生 Messages 在同一步内按 `llm-deepseek.config.retryPolicy` 重试提供商错误。默认 normal 最多重试 5 次，重试码为 `EMPTY_RESPONSE`、`RATE_LIMIT`、`SERVER`、`TIMEOUT`、`TRANSPORT`，退避从 500 ms 起、上限 10 s、抖动比例 0.1。显式 profile 可禁用 `llm-retry`，或按提供商策略选 always。正常模式拒绝超过退避上限的 Retry-After。取消结束等待，只有成功完成的模型响应可发起工具调用。可见文本一旦流到 CLI，随后失败会结束当前步并记录失败尝试，以免再次输出同一段文本。 | 用同一回环服务对照 Rust 和锁定官方 Headless。覆盖退避、输出前后的流错误、取消及单次工具执行。 |
| `R-21` | 标准 DeepSeek 模型配置的已存 PNG、JPEG 和 WebP 在无需改变尺寸或编码且不存在原包缓存变体时，Rust 直接从配置的 DSH Home 读取对象，校验已打开的物理路径、长度、摘要、媒体类型和尺寸，生成相同的内联 Base64 和句柄文字。标准路由的图片用量及已卸载或纯文本占位也可在 Rust 计算。非标准配置、需转码及原包缓存变体可按需用锁定原包。 | 同一日志对照两种后端的完整模型请求、尺寸、用量、重启续写及无 Node 路径。验证缺失、哈希或元数据不一致、越界对象、需缩放及原包变体。 |
| `R-23` | 标准 `attachment-local` 配置下，Rust 对符合原包原字节接纳策略的单帧 8 位 RGB／RGBA PNG、JPEG 和 WebP 完整解码。每张至多 4 MiB、4,194,304 像素和 8192 长边，每批最多 20 张。整批图像验证通过后按 SL-50 发布源字节。需重新规范化、无法由原生解码器确认或自定义接纳配置时，默认由锁定原包处理整个输入批次。`--image-ingest rust\|dsh` 可固定新图入库后端，`--image-projection` 独立选择投影及计量。 | 对照原包及原生的完整请求、对象字节和引用，覆盖同内容异名、并发去重、方向元数据回退、完整头部但坏像素数据、越界目录和官方双向续跑。用空 `PATH` 且无 DSH 安装验证原生路径。[首次入库对照](../progress/evidence/m0.5/cli-native-image-ingest-ab.json) |

`--image-projection dsh` 强制使用锁定原包投影和计价，`--image-projection rust` 要求这些步骤采用 Rust。支持直接投影的存量会话可以省略 DSH 安装。图片内容校验或路径错误在发送模型请求前终止。[原生与原包投影对照](../progress/evidence/m0.5/cli-native-image-projection-ab.json)

`R-27` 的默认图片传输为 `inline`。`--image-transport files` 在通过本地对象校验后，将用户消息和工具结果中的图片通过同一已验证端点上传，按有效期在后续 Messages 请求发送 `file_id` 和 Files beta 标头。有文件和工具历史变更时发送两个 beta。远端 ID 索引采用锁定原包的 `DSH_HOME/llm-deepseek/files-v3.json`，缓存键绑定端点、凭据摘要和请求图片变体，写入复用原包的文件锁名称。会话持久化使用原有附件引用。

上传或缓存不可用时按内联限额回退。服务明确拒绝已引用的过期或无效 ID 时，移除该次请求的相应缓存代并在发出模型片段前重建一次。并发上传时保留抢先发布的映射，丢弃本次多余上传。验证覆盖双向重启接管、凭据和端点隔离、并发、提前刷新、失效重试及内联回退。[对照及基准](../progress/evidence/m0.5/deepseek-files-package-proof.json)

Rust 接回 Headless 续写的会话时，保留历史开发者文本。模型、工具签名或已有工具顺序变化时，搭建新的请求序列。支持延迟声明的路由按 R-15 投影当前序列的工具增删。[回环复现脚本](../../tools/m0.2/cli-retry.mjs)

`R-51` 在同一会话租约内复用已编码的纯文本历史前缀时，按前缀的 JSON 字节数初始化请求缓冲区。请求继续由同一序列化规则生成。验收使用同一份历史和工具授权逐字节比较整份请求，并由锁定原包读回会话。[实现](../../crates/agent-core/src/deepseek/messages.rs) · [解包对照](../progress/evidence/m0.5/request-buffer-package-ab.json)

### M0.3 Headless 一次性执行

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `C-12` | Windows 的 `dshr --profile headless` 和 `dshr headless` 共用 Rust 模型、工具和会话运行时。接受命令行任务或标准输入，省略 `--session-id` 时生成新 ID。指定 ID 时持有写入租约并检查已存工作区、agent preset 和会话来源。拒绝未知 ID 及直接驱动子会话。统一的 `dshr.exe` 以无参数和顶层 `--profile desktop` 启动 GPUI，作为 DSHR 扩展。 | 用同样的 Headless 参数对照任务、stdin、输出、退出码、会话接管和非法输入。检查拒绝后无新会话或事件。在缺少 CEF 资源时复跑 CLI，并用开始菜单、无参数和桌面 profile 验证 GPUI。 |
| `C-13` | Headless 的 `--json` 按锁定版协议输出 `session`、状态、已提交的文本与思考、工具派发与追加结果，以及无损的 `final`。步骤用量只在所有尝试均有报告时累计。普通行保留 8 KiB 字符串、32 KiB 整行和 64 层嵌套上限。命名入口的参数错误向 JSON 调用方输出一条错误记录；运行期错误也输出 stderr 诊断。 | 固定 Messages 响应，对照官方顺序、内容、用量及退出状态，并将流与本地 v4 日志逐项核对。测试错误、取消和超限输出。 |

命名入口按锁定版接收 Headless 的任务、`--json`、`--session-id`、权限和额外目录参数。数据默认存到显式 `DSH_HOME` 的 `sessions`，无该环境变量时使用 DSHR 自有的 `~/.dshr/sessions`。指定现有 `--dsh-install` 时按命名 Headless 装配已安装的锁定版 bundle、profile 层、Home 层和启动 `--patch` 层，沿用原包的会话根配置。`--data-dir` 可显式指定会话目录。旧子命令下的 `--profile FILE` 继续加载 DSHR JSON 文件。[锁定版同参数 Windows 对照](../progress/evidence/m0.5/headless-profile-entry.json)

`headless` 接受 DSHR 的 `--data-dir`、JSON profile 和显式工具授权。文件权限按 R-24 执行。显式启用审批应答端时按 R-25 增加请求行。子代理树等待及文本模式的即时思考诊断继续验收。`dshr run --json` 保留现有 Core 通知协议。Rust Messages 接口在两种模式下均保留显式报告的零缓存用量，省略未报告的缓存用量。

`R-71` 支持 `headless --add-dir DIR` 的重复绝对目录参数和 `sandbox-policy.config.additionalWritableRoots` 的字面列表。锁定 Headless 表达式从本次启动取得目录。由 profile 覆盖该表达式时，未纳入实际列表的命令行目录在首个模型请求前拒绝。`workspace-write` 下，Rust 在文件操作时核对目录存在及物理路径。无效目录返回 `SANDBOX_INVALID_ROOT`。`read`、`write` 和 `edit` 共用该作用域及原有文件版本校验，Node 原包经 Rust 回调访问。R-25 的一次性批准可绑定额外目录中的绝对文件路径。当前授权来自本次运行参数及 profile，恢复 v4 会话按新运行配置重新计算。Windows PowerShell 继续按进程沙箱授权。[行为用例](../../tools/m0.5/additional-write-roots-headless.mjs)

锁定版 Headless 用 `permission/preset`、`sandbox/mode`、`approval/policy` 持久化当前授权。运行时先应用 `--permission-mode`，再应用显式 `--approval-policy`。续跑省略参数时沿用原值。原版在只读和工作区可写模式都声明 `write`。只读调用返回工具错误并保留文件，切回工作区可写后同一工具可修改工作区文件。[锁定版证据](../progress/evidence/m0.5/headless-permission-baseline.json)

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `R-24` | Windows `run` 和 `headless` 支持 `--permission-mode PRESET` 及 `--approval-policy ask\|never`。标准 preset 支持 `read-only`、`workspace-write` 和 `danger-full-access`。已选 DSH profile 的 `permission.config.presets` 可定义字面命名项并替换整个目录。新会话先采用 `defaultPreset`，省略时采用按原包键顺序首个匹配当前 sandbox 和审批默认值的项。再应用显式 preset，最后应用显式审批策略。续跑保留已记录的权限，同权限别名的切换单独记录名称。只读会话继续声明已授权的 `write`、`edit`，Core 在调用文件工具后端前返回 `FS_SANDBOX_DENIED`。`danger-full-access` 原生放开工作区文件边界与自动审批，但仍保留活跃会话 `data_root` 写保护和文件名校验。扩大文件权限的请求按 `never` 记录 `rejected`（非 `danger-full-access` 下），按无应答端的 `ask` 记录 `unavailable`。 | 比较原版和 Rust 的默认选择、别名、覆盖顺序、重启和会话往返。逐项核对原始历史前缀、权限事件、工具声明、拒绝类别、Node 启动次数和实际文件内容。[标准权限往返](../progress/evidence/m0.5/session-permission-package-proof.json) · [自定义 preset 对照](../progress/evidence/m0.5/custom-permission-package-proof.json) |
| `R-25` | Windows `run` 与 `headless` 可用 `--approval-stdio` 选择实际应答端。任务从命令行提供。控制台展示工具、绝对目标及理由，A 批准一次、D 拒绝、Esc 撤回。管道模式加 `--json`，在标准输出发送 `approval_request`，标准输入用同一请求 ID 回复 `allow-once`、`rejected` 或 `cancelled`。每行回复最多 4 KiB。Core 在一次性的 `allowed-once` 持久化后才调用文件工具。授权仅作用于已注册、已获工具授权的这次 `write` 或 `edit`，绝对目标须位于会话工作区或 R-71 中显式授予的额外目录。迟到的其他请求回复不能授予当前调用。断开或无效回复记为 `unavailable`，回合取消或超时记为 `cancelled`。 | 核对原包审批服务的允许、拒绝、策略短路和晚回复语义。用真实控制台输入及标准流验证允许、重放、拒绝、取消、超时、断开、无效回复、越界和目录变化，原包逐条读回审计。[标准流用例](../progress/evidence/m0.5/approval-stdio-interop.json) · [控制台](../progress/evidence/m0.5/approval-console-proof.json) |

动态 `auto` 需要原版 runner 中启用的审核集成。锁定版官方 Headless 默认配置和 DSHR 都会拒绝 `auto`，且在发起模型请求之前退出。`danger-full-access` 已由 Rust Core 与桌面端原生支持（默认配合 `ApprovalPolicy::Never`），文件操作仍保护活跃会话 `data_root`。与配置联动的模型提示、Shell 及其他工具的审批继续按 R-02 验收。[默认配置的实测](../progress/evidence/m0.5/custom-permission-auto-availability.json)

### M0.4 系统提示和目录上下文

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `R-08` | 显式 DSH profile 启用 `system-prompt` 时，Windows CLI 在新会话首条用户消息前写入系统头。按锁定版顺序渲染身份、`personaPrefix`、已授权文件工具提示和 `personaSuffix`，支持严格的 `{{model}}`、`{{provider}}` 插值和已接入工具的 `toolOrder`。续跑按 R-14 采用已有提示或渲染更新。 | 用回环 Messages 核对首请求和 v4 顺序，比较官方支持段落。覆盖禁用、错误模板、工具排序、重启和双向读回。 |
| `R-09` | 同一 profile 下，启用目录职责时按原版结构写入 `working-directory:current` 运行上下文。目录变化后更新，重开未变时复用已有快照。关闭目录职责时可清除已存运行上下文。`includeRuntimeContext: false` 保留目录这一必需段落。 | 对照原版目录初始化和切换，验证连续请求、重开和重复清理只保留必要快照。 |
| `R-10` | Windows CLI 根据已提交 v4 记录恢复有效消息顺序。区间替换占据原起始位置，清空的系统节点和未知可忽略事件只保留在日志中。对锁定版默认模型目录，Flash 将有效的后续系统提示放在相应用户或工具结果之后，Pro 将最后一个有效提示放到请求开头。 | 用原包写入带压缩摘要、旧系统头替换和清空的历史，逐条对照锁定版消息折叠和 Flash 模型请求，检查 Pro 请求及双向续写。在千轮历史上连续派发八个工具步骤，比较新旧构建所发的全部请求。 |
| `R-11` | 显式 DSH profile 的 DeepSeek API Key 路径按 CLI 参数及 `agent-default-model` 选择路由。思考档位依次使用 CLI、同模型 profile 设置、同模型已存显式选择、适配器默认。选中目录项的输出上限、上下文窗口与历史提示能力用于 HTTP 请求和日志。 | 对照原版 profile 默认模型、档位、输出上限和上下文，覆盖 CLI 覆盖、同模型恢复、换模型、目录覆盖及无效配置。 |
| `R-12` | DeepSeek Messages 在一次 CLI 运行的首个模型请求前提交 v4 `request/header` 和变化的 `request/context`。重启续跑写入 `resume`。同一回合的工具步骤和重试复用该记录。换模型写入一次可见通知并开启新序列，工具集变化按 R-15 判断是否开启新序列。工具增删按注册顺序写入，新增声明通过 `headerSeq` 指向对应定义。 | 对照原版请求记录和标记，核对先后顺序、挂载及移除工具、同一模型改档位、多步工具调用、重试和原版接续。 |
| `R-13` | 已完成工具步骤并继续本回合时，在一个已提交批次内按原顺序写入 `step/end`、下一步队列消费、`step/start` 和被消费的消息。此批次发生在工具调用、检查点和结果完成提交之后。CLI 按记录顺序通知，下一次模型请求只读取已提交事件。 | 比较新旧 Rust 构建的完整事件和模型请求，从同一批次的截断前缀恢复，验证工具不被重放及原包可读。 |
| `R-14` | 显式 DSH profile 的 DeepSeek Messages 请求允许更新 Rust 生成的系统提示。当前可见系统节点均有 `dshrPromptVersion: 1` 时，支持历史内更新且继续同一序列的路由追加变化后的非空提示。换到仅支持开头提示的路由、关闭提示或新序列且提示变化时，替换头部并清空已生效的尾部提示。支持历史更新的路由在有效文本相同时保留前缀。官方或旧版接管后出现未标记节点时，Rust 保留已存系统提示。 | 对照锁定版 Flash 和 Pro 的 v4 事件和模型请求，覆盖 persona、授权工具、切换路由、禁用、重启、无 profile 和双向接管。 |
| `R-15` | Flash 新增工具时保留已有工具声明的顺序，并从 v4 `developer/message` 解析 `tool_addition`。新增定义以 `defer_loading: true` 随每次请求声明。移除工具、从空工具集增加工具、改变已声明的 schema 或相对顺序时重建声明。Pro 和缺少完整工具历史的请求使用当前工具的顶层声明。显式自定义 `in-history` 目录可投影历史移除，Rust 本地仍按当下注册和授权执行。 | 对照锁定 Session 工具历史及 LLM 投影，检查序列、请求前缀、工具执行与回填、原版接管和不完整记录。用真实 Flash 请求验证新增能力。 |
| `R-16` | 已验证的模型响应若包含工具调用，将 `assistant/message` 与首个 `tool/call` 按原顺序提交。只有提交完成、通知送达且取消检查通过后才执行工具。已经记录派发但还没有结果的调用按 v4 记录结果未知。尚未记录派发的调用按未启动处理。后续调用仍按顺序派发和结算。 | 比较连续短工具回合的原版读回和请求，验证首个派发批次写到一半、提交后取消或通知失败、拒绝、同一模型响应带多个工具和重新打开后的恢复。[派发与恢复对照](../progress/evidence/m0.5/first-dispatch-interop.json) |
| `R-17` | Windows DeepSeek CLI 按标准 `compaction-basic` 压力和近期保留预算自动压缩。支持 `auto: false`、禁用配置条目和按模型覆盖。文本按 UTF-16 密度估算，图片按 R-21 的目标模型规则计量，已匹配的路由可用更高的提供商用量修正估算。纯文本路径无需启动 Node。压缩保留系统头、当前生效的系统更新、最近用户输入和完整的工具调用与结果配对。摘要使用单独的模型请求和配置上限。只有可缩短历史的文本摘要才提交检查点。提供商确认窗口溢出时，最多按配置在实际落盘缩短后重试。 | 固定回包，对照阈值触发、超限、摘要失败、取消、按模型覆盖、有效系统更新、工具切点和原版双向读回。用相同图片分别核对视觉、文本和已标记卸载的消息块。摘要请求的图片超限按 `R-35` 处理，一般文件附件继续验收。[实测](../progress/evidence/m0.5/compaction-controls-interop.json) |
| `R-18` | 开启自动压缩时，换模型先用目标模型的压力预算重新计量可见历史及保存的工具声明，舍弃旧模型用量锚点。需压缩时，默认用保存的旧路由和工具声明生成摘要。达到目标预算后才提交新路由及通知。摘要失败、取消、预算无效或仍超限时保留旧路由。 | 从原版保存的 Pro 历史切到 Flash，分别覆盖超限和阈值以下。核对摘要先于新路由、旧工具只出现在摘要请求、无效预算与取消均未写入新路由。图片用例核对目标视觉模型计量与旧文本模型摘要投影。[实测](../progress/evidence/m0.5/compaction-controls-interop.json) |
| `R-19` | 在两个压缩相关配置条目启用时，`dshr compact` 或回合输入 `/compact` 可压缩既有空闲会话。即使 `auto: false`，也可手动运行。CLI 保留系统提示、最近用户输入和完整的工具配对。历史没有可选区间时返回空操作成功。取消以退出码 `130` 结算。 | 测手动压缩的初始化、成功、空操作、摘要错误、取消及活动会话。核对不存在新的模型回合，命令关联检查点生效且由官方 Headless 接续。[实测](../progress/evidence/m0.5/compaction-controls-interop.json) |
| `R-20` | Windows CLI 在自动压缩达到当前或目标路由阈值时，先用 `tool-result-pruner` 按 Unicode 码点裁剪可见工具结果，再重新计量。回落到阈值以下时直接发送普通请求。提供商确认上下文溢出时同样先裁剪，已落盘的裁剪可作为重试依据。默认预算为 `thresholdChars: 8192`、`headChars: 4096`、`tailChars: 1024`。裁剪保留其他内容块的顺序。遵循 profile 中的禁用和预算设置。 | 对照锁定原包的多块 Unicode 输入、边界长度、标记位置和落盘结果。验证高低压力、禁用、换模型及摘要失败后的溢出重试。用相同历史和模型回包比较功能与耗时。[原版基线](../progress/evidence/m0.5/cli-tool-result-pruner-baseline.json) · [互操作证据](../progress/evidence/m0.5/tool-result-pruner-interop.json) |

新建会话未选择 DSH profile 或该 profile 禁用系统提示时，使用空系统头。显式 profile 使用 `dshrPromptVersion` 标记 CLI 生成的系统节点，无 profile 和脚本化模型续跑沿用已有提示。沙箱、审批、子代理和第三方插件的额外段落继续随原包能力验收。[基线复现](../../tools/m0.5/system-prompt-interop.mjs) · [动态更新复现](../../tools/m0.5/dynamic-prompt-interop.mjs)

### M0.3 工作区指令

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `C-08` | Windows CLI 使用启用的 `agent-instructions` DSH profile 条目，或由 `--workspace-instructions` 显式启用。Rust 在当前工作目录范围内发现、授权读取并渲染常用指令，生成与锁定原包相同的来源和变化记录。指令按原版的用户上下文顺序进入模型请求，持久化为带 `agent-instructions` 来源的用户消息。同一工作区的相同状态续跑时采用已有历史。 | 同一 profile 对照锁定版 Headless 和 Rust、Node 两种后端的指令块及 v4 来源。验证全局、项目及本地候选，变化、移除及成功文件工具触发的嵌套目录指令。 |
| `C-09` | 文件读取限于已发现项目根下允许的指令文件名，以及 DSH Home 和 Agents Home 各自的 `AGENTS.md`。Rust 校验打开的目标保持在允许的根内。缺少候选且历史无此类指令时不启动执行器。 | 验证禁用、无 Node 的空目录、越界联接、原包字节预算及取消。 |

在预算内的 UTF-8 指令及单个已成功提交的文件工具触发由 Rust 处理。默认在需要原包预算裁剪、同一步累积多个文件结果或其他暂由原包处理的情况，按需启动锁定原包并在该次运行沿用。`--instructions-backend dsh` 选择原包，可在同一 profile 和历史上切回。`--instructions-backend rust` 只运行原生路径，遇到需要原包的情况返回诊断。原包通过同一 Rust 只读授权接口读取文件。独立启用原生 `--workspace-instructions` 无需 DSH 安装，使用原包时需要 `--dsh-install` 或 profile 安装路径。项目根标记限普通文件名。未启用的 profile 继续使用已持久化上下文。[原包基线](../progress/evidence/m0.5/cli-workspace-instructions.json)

### M0.3 文件技能

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `C-10` | Windows CLI 的 `--allow-tool skill` 在支持的文件技能配置上用 Rust 发现、排序和调用文件技能，使用锁定版工具 schema、目录及 v4 事件。直接用户消息中的 `/name` 及模型调用分别遵循各自的权限。`--skill-backend dsh` 可切回锁定原包，`--skill-backend rust` 要求使用 Rust。自动选择遇到无法复现的 YAML、同一根内的重名排序或非标准配置时使用原包。 | 对照官方工作区、用户、自定义和随包根、重名优先级、两种调用权限和工具错误，比较 schema、模型请求、目录、工具结果和双向续写。 |
| `C-11` | Rust 仅访问授权技能根和技能文件，校验最终打开的文件仍在授权根内。短生命周期 CLI 在步骤边界重新发现技能，模型加载时重新读取已选文件。纯 Rust 路径及兼容后端的空根跳过可在空 `PATH` 运行。 | 测试文件增删、同回合重读、越界联接及未授权调用。复验跨进程续跑、目录更新、取消和无 Node 的完整技能调用。 |

项目根由最近的 `.git` 标记确定。文件技能覆盖项目、用户、自定义和随包根中的独立 Markdown 与技能目录的 `SKILL.md`。原包后端可复用原包文件工具及待办的 Node 执行器，每组在独立的 Cordis 上下文运行。Windows 沙箱额外注册的诊断技能随 `sandbox` 条目验收。[复现脚本](../../tools/m0.5/skills-interop.mjs) · [原生与原包后端对照](../progress/evidence/m0.5/cli-native-skills-ab.json)

### M0.3 兼容执行器

首个入口用 Rust `cordis-core 0.6.1` 的 Fiber 依赖表和发布记录实现 `C-02`。兼容 Worker 为原包提供实际 JS 依赖和活的 `Session`，Rust 仅在收到成功回执后发布对应 service。依赖被撤销时先停用 Rust Fiber，随后卸载 JS 依赖。连接断开时下一次宿主操作撤销执行器和其依赖代理。重连按保留的依赖集合重新装载，在新的 Worker 中发布一个实例。[宿主实现](../../crates/plugin-host/src/lib.rs) · [实测](../progress/evidence/m0.3/plugin-host-interop.json)

标准输入输出协议 `1` 继续用于专用串行 Worker。ToolWorker 和兼容模型 Worker 使用协议 `2`。两种协议均以 LF 分帧、校验版本与请求 ID、限制单帧至 8 MiB，并保持跨 Unicode 行分隔符的正文。协议 2 按请求 ID 隔离分块、响应、取消以及回调序号。排队时间、分块和分页均计入调用时限。不同服务的队列可并发，同一队列的有状态操作与分页按序完成。每条连接最多接受 16 个待完成的请求，以专用收发任务推进，回调收据和取消优先于待发送的数据帧。[Rust 多路复用](../../crates/plugin-host/src/executor-mux.rs) · [Node 多路复用](../../crates/plugin-host/src/executor-mux.mjs)

每个 ToolWorker 按需启动一个 Node 进程，各原包适配器保留自己的 Cordis 上下文。取消首先针对请求。Node 未能在 500 ms 内结束取消时，Rust 撤销该连接并关闭 Worker；连接上其他请求收到失败，迟到结果不会进入新连接。显式停止直接关闭传输，留 750 ms 给 Node 清理，超时后终止子进程。未修改的 JS `session-title` 保留同步 waterfall 和对象身份。原包的 `session/flush` 仍由 Rust 的会话写入者按耐久提交边界回执。[执行器](../../crates/plugin-host/src/executor.rs) · [会话回调](../../crates/plugin-host/src/executor.mjs)

原包模型的首条可见增量立即发送。后续批次在约 8 ms、32 项或 64 KiB 时发送，较大的单项独立发送。Rust 按原顺序展开每批文本、推理和工具参数事件，每批确认一次，模型流完成前发送末批。[模型桥接](../../crates/plugin-host/src/model.rs) · [分批发送](../../crates/plugin-host/src/model-stream.mjs)

建立新 Worker 时，Rust 将当前所需的会话依赖附在版本协商请求中。已有共享 Worker 时，以一次请求补齐这些依赖。Node 并发导入锁定版本的模块，沿用依赖顺序挂载并逐项核验服务。Rust 收到成功回执后发布对应 Cordis 服务。连接期间批量加载失败会回收 Worker。运行中单项服务的启用和撤销仍由 Rust 管理。[进程内外两种首用顺序](../progress/evidence/m0.5/cli-mixed-dependency-batch.json)

快照请求只编码一次正文。完整报文可放进 8 MiB 帧时直接发送。超出时按 UTF-8 字符边界分块，最终提交才执行该请求，继续校验每帧和回调的 ID。原版执行器恢复会话所见的事件、内容和顺序一致。[千轮对照](../progress/evidence/m0.5/cli-ipc-frame-ab.json) · [超限分块对照](../progress/evidence/m0.5/cli-ipc-frame-large.json)

#### 共享 Cordis 宿主验证

`C-14` Windows `dshr headless` 使用已初始化的 `headless` Cordis profile 时，先比较实际装配与锁定发行版条目。额外启用的插件、需由 Cordis 解析的条目变更或经 `--allow-tool` 授权的 Cordis 工具会触发共享宿主。仅使用标准 Rust 路径时直接运行 Rust，验收在正常 `PATH` 下统计过程中的全部子进程。专用兼容执行器沿用各自入口。

Node 通过官方 Loader 装配 JS 依赖，Rust 接管默认 Agent Loop、运行入口和会话写入。共享宿主公布原版全局工具注册表中经 `--allow-tool` 授权的额外工具，并在派发时核对注册身份。`agent/pre-step` 在 Node 内调用 waterfall，Rust 在写入 `step/start` 和消息前消费接纳决定。拒绝产生 `turn/end` 的 `blocked` 终态。

首批覆盖独立 v4 根会话。共享 Node 宿主逐次接收已提交的连续事件，保留原事件序号、时间和同一个活 Session。额外工具使用文本结果。动态工具清单、插件会话写入、请求序列重启、Agent 生命周期的完整投影、驱动替换、跨会话共享和通用 `llm/stream` 桥接继续另行验收。默认 profile 的运行入口和专用兼容执行器沿用现有配置。[提案 P-0002](../proposal/0002-rust-cordis-runtime.md#共享宿主验证切片) · [对照脚本](../../tools/m0.5/shared-cordis-headless.mjs)

`C-15` 共享宿主使用 IPC 协议 2。单条标准流连接允许多个在途请求，结果按请求 ID 路由，回调和回执同时核对请求 ID 与调用内序号。取消针对单个请求的 `AbortSignal`，旧回执不会交给其他请求。Headless 后端仅并行执行模型同一步骤中连续的已授权共享工具调用，且原包对各自参数声明可并发。Rust 在派发前按模型调用顺序提交 `tool/call`，统一同步已提交会话视图，再按原顺序提交 `tool/result`。`session/flush` 校验调用身份和游标，由 Rust 确认持久化。工具的 `timeoutMs` 可独立取消其 IPC 请求。验收覆盖同一 Worker 的重叠执行、超时隔离、正反向回调配对、顺序提交和不可并发工具的串行行为。

`C-16` 验证同一次共享宿主运行内，同工作区的根会话和受其委托的子会话共用一个 Worker。Node 按会话 ID 注册各自的活对象。Rust 分别同步并校验两个 v4 游标。带种子的子会话从 Rust 已提交的继承边界构建。关闭任一会话时撤销其对象和回调范围。验证独立历史、同一 Node PID 以及子会话结束后父会话继续执行。

`C-17` 在共享 profile 装配 `llm/stream` 监听器后，Rust 主回合把模型流接入原版 Cordis waterfall。监听器通过 `next()` 按需消费由 Rust 模型适配器生成的块，也可返回替代流。IPC 校验会话 ID 和同步游标，Rust 用最终文本、工具调用、用量和终态提交会话。原生请求的路由与参数由 Rust 决定。验收对照官方 Headless 的流包装、无上游调用的替换，以及包装后的工具派发。

`C-18` 共享宿主按现有 Cordis profile 装配驱动。标准 `agent-loop` 条目由 Rust 实现。禁用、替换该条目或由 Cordis 求值其配置时，宿主使用已注册的 `AgentFactory`，缺少工厂时报告注册错误。工厂负责根会话文本回合，Rust 持有本地会话写句柄。Node 持有一个与当前根会话绑定的持久化代理。打开、追加和刷新校验会话与偏移，模型流和工具执行前可确认检查点。模型与凭据来自 Cordis profile，工具使用 `--allow-tool` 显式授权的 Cordis 注册项。验收覆盖标准驱动、替换工厂、重开同一 v4 会话以及无工厂错误。

### M0.3 会话标题

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `R-22` | Windows CLI 的显式 DSH profile 按 `session-title` 的字数和 UTF-8 字节配置生成临时标题。首条有效人类输入、已提交的主请求路由、无已存标题且会话既非 seed 也非子代理时，可通过锁定原包生成模型标题。原包工作与首个模型请求并行。主请求返回时撤销尚未完成的标题任务，继续显示已提交的临时标题。配置禁用 `session-title-llm` 或输入超限时只生成临时标题。手动改名固定标题，后续对话保持固定值。`title --refresh` 按同一 profile 调用原包，成功时替换固定值，出错时保留现有标题。 | 对照原版首轮、禁用、超限、拒绝、慢标题取消、Unicode、手动改名和显式刷新。核对 v4 审计记录、续写前缀和工件散列。[对照脚本](../../tools/m0.5/auto-title-interop.mjs) · [验证结果](../progress/evidence/m0.5/auto-title-interop.json) |

标题兼容进程使用主 CLI 的 `DEEPSEEK_API_KEY` 和 `DEEPSEEK_BASE_URL`，可执行 `deepseek-official` 路由。Rust 按 SL-49 控制审计写入和结果接纳。官方可让自动标题继续执行到整个 Headless 回合结束，混合版当前以首个主请求结束为关闭点。主请求提前结束时可通过显式刷新补生成标题。

### M0.3 DSH profile 配置装配

`dshr profile --dsh-install DIR [--dsh-home DIR] [--profile NAME] [--patch FILE]...` 输出 JSON 配置计划。默认 `headless`，`base` 可单独查看。读取命名 profile 的 `package.json`，按 `dsh.profile.bundles` 顺序从锁定安装及 profile 查找 bundle，并读其 `dsh.bundle.patch` 的单路径或有序文件列表。随后应用 profile、DSH Home 下的 `cordis.patch.yml` 和命令行的 `--patch`。`--dump-default-config` 仅应用 bundle 层。显式 Home 优先于 `DSH_HOME`。两者都缺省时使用内置 Base 或 Headless bundle 组合。旧 Headless 默认 bundle 组合在内存中升级，命令全程只读。

条目按插入顺序保留。目标补丁按 `id` 定位，可用 `name` 断言身份。覆盖 `config` 时整块替换。组内插入和相对插件文件路径沿用原版规则。`!!js` 标记保留为 `{"__jsExpr":"表达式"}`。缺失 bundle、版本不符和无效补丁返回可定位错误。目标未找到或名称断言不符时跳过该补丁，并在计划里列出源文件和条目序号。Windows x64 已逐项比对 Base 99 项、Headless 101 项和带覆盖层的自定义 profile。[实现](../../crates/plugin-host/src/profile.rs) · [对照证据](../progress/evidence/m0.5/profile-interop.json)

`R-47` 对已初始化且可信的 DSH profile 增加 `dshr profile --settings` 和 `dshr profile --edit-settings FILE`。两个操作都由短生命周期 Node Worker 装配锁定 profile 和原包 `settings`、`config-editor` 服务。装配期间禁用锁定的 Headless 任务执行入口及遥测。设置读取返回条目 `ns`、schema、有效值与修改目标，沿用原包的秘密字段脱敏规则。编辑文件提供 `namespace`、从 `--settings` 取得的 `revision`，以及一个非空 `operations` 列表。操作为指定字段路径的 `set` 或 `unset`。`unset` 沿用原包的重置规则，普通字段恢复为继承值，数组索引清除对应元素。成功时返回实际生效的条目。读取后来源发生变化或原包更新时检测到版本冲突，会返回 `SETTINGS_CONFLICT`。原包在编辑锁内重新组合配置，检查更高层覆盖，并负责原子写入和恢复。会话命令沿用独立的 profile 装配流程。[设置执行器](../../crates/plugin-host/src/settings.mjs) · [解包验证](../progress/evidence/m0.5/settings-profile-package-proof.json)

会话命令可通过现有 JSON profile 的 `dshProfile` 显式使用该计划。已接入 `session-persistence-jsonl`、`session-title`、`tool-todo` 和 Windows 文本搜索与读取。启动时检查当前命令所需条目的启用状态及包名。尚需运行时求值的禁用条件和已接入条目的注入覆写会返回具体错误。其他条目的实际激活、动态服务依赖和包级兼容性检查仍按 `C-01` 和 `C-02` 验收。[会话命令配置](0002-session-log.md#profile-内选择持久化后端)

`R-49` 为已初始化且可信的 DSH profile 提供 `dshr profile --plugins`、`--bundles`、`--set-plugin ENTRY enabled|disabled` 和 `--set-bundle NAME enabled|disabled`。选择 profile 与覆盖层的方式沿用 R-47。插件启停使用原包列表的 `entryId`，Bundle 启停使用已配置或可用的包名。锁定 Node 原包 `plugin-manager` 负责列出运行条目、检查受保护项、持久保存启用状态和应用变更。CLI 返回 `application`、`changed`、可用的 `restartReason` 或原包错误码。Headless 默认在下次装配应用，显式启用 HMR 时沿用原包的配置热重载语义。管理 Worker 在原包装配成功后提交就绪通知，等待初始 HMR 队列结算，再处理命令。Headless 任务入口和遥测沿用 R-47 的禁用配置。[管理 Worker](../../crates/plugin-host/src/settings.mjs) · [解包验证](../progress/evidence/m0.5/plugin-manager-package-proof.json)

R-49 管理 Worker 由锁定 Node 包提供 Typert 注册表、Loader 集成、Gateway 和访问策略服务。已对照原包 Host 清单自动发现、schema 注册与撤销、owner 宿主内调用、额外参数拒绝、访客拒绝和取消访问流。外部传输的验收随其调用入口开展。[宿主内对照](../progress/m0.md#m03-typert-管理宿主)

R-55 管理 Worker 显式启用 `tool-plugin-manager` 时装配锁定原包，产生 `plugin_manager` 工具声明。权限维持在 `workspace-write` 且没有审批上下文时，原包拒绝配置修改。Windows Headless 的模型入口由 R-78 接入。原包 `plugin-package-inventory-deepseek` 可在管理 Worker 为合成 Messages 请求准备 v1 包清单，按名称、版本去重及排序，排除禁用条目，并尊重 `enabled: false`。Rust 模型请求的清单字段与 Agent 预设纳入后续请求验收。[解包对照](../progress/evidence/m0.5/r55-management-profile-proof.json)

Windows profile 管理 Worker 可显式启用锁定原包的 `authorization`、`credentials` 与 `deepseek-account`。用临时存储验证取消后无凭据记录、授权成功后重开可读，以及公开视图只返回脱敏信息。账号原包仅向配置的推理源提供 token，收到 401 会清理被拒绝的凭据。在同一 Worker 中验证了 `llm-deepseek-account` 的清单与 Messages 流，以及 `llm-pi-ai` 读取当前管理凭据和 OpenAI Completions 流。真实浏览器登录按原版账号入口验收。[解包对照](../progress/evidence/m0.5/model-account-profile-r55.json)

`R-76` 定义 Windows `run` 和 `headless` 的 pi-ai 主回合入口。在显式 DSH profile 中，`agent-default-model.provider` 选择 `llm-pi-ai.config.providers` 中字面配置的路由。Rust 校验锁定包和模型注册，由专用 Node Worker 装配原版 `llm`、`llm-pi-ai` 以及已启用的本地凭据服务。工作由同一 Worker 服务该回合内的连续模型请求。命名环境凭据通过进程内的启动环境快照交给原包，原包在启用本地凭据服务时先解析已有记录。显式 `--model ID` 保留 DeepSeek API Key 入口。

Rust 向 Worker 提供可见会话表面、已授权工具声明和选中的模型预算。模型流映射到 Rust 的文本、推理、用量及工具调用结算，原包的 replay 元数据进入 v4 日志。Rust 持有工具授权和实际派发。取消运行中的请求时回收模型 Worker。解包对照覆盖 OpenAI Completions 的标准文本、顶层工具回填、缺凭据拒绝、改用本地凭据和双向续跑。附件、自动压缩和 pi-ai 子回合继续按对应能力验收。[Headless 对照](../progress/evidence/m0.5/r76-pi-ai-package.json) · [run 入口对照](../progress/evidence/m0.5/r76-pi-ai-run-entry.json) · [验证脚本](../../tools/m0.5/pi-ai-cli-interop.mjs)

`R-77` 在 `run` 和 `headless` 中接入显式选择的 `deepseek-account`。该路由要求 profile 启用锁定原包的 `credentials`、`authorization`、`deepseek-account` 和 `llm-deepseek-account`。兼容 Worker 从当前 DSH Home 的原包记录读取凭据。模型清单、推理源校验、Messages 请求和 401 后删除被拒令牌由锁定原包负责。Rust 记录脱敏后的 `ACCOUNT_SIGN_IN_REQUIRED` 或 `ACCOUNT_TOKEN_INVALID`，保留适用的 HTTP 状态码，并沿用统一的工具授权、取消及 v4 写入。标准文本和顶层工具为当前验收范围。账号附件和子回合按相应入口验收。[解包对照](../progress/evidence/m0.5/r77-account-package.json) · [验证脚本](../../tools/m0.5/deepseek-account-cli-interop.mjs)

`R-78a` Core 的 `ToolExecution::ProfileManagement` 回调消费审批产生的 `ApprovedProfileCall` 和取消令牌。该调用限定原工具、路径、调用 ID、已批准参数和模式。执行器使用 Rust 选择的原包注册表，向插件提供授权方法及原策略服务的单次解析结果，不改全局默认策略。通用管理请求拒绝自行声明的 `approvedTool`。验证批准后拒绝下一次操作、取消、重开及原版日志读取。

`R-78` 为显式启用 `tool-plugin-manager` 的已初始化 DSH profile 开放根会话 `--allow-tool plugin_manager`。Rust 直接披露锁定工具定义。审批端显示 profile 实际路径和精确操作参数，Rust 按调用 ID 持久化审批请求和决定。拒绝、缺审批端和审批中取消时不装配管理 Worker。批准后启动现有 profile 管理 Worker，重查路径和已启用的原包工具定义，通过单次调用上下文派发给锁定原包。原包负责已派发操作的结算及重启要求。当前证据覆盖本地清单、停用和审批，安装、升级与卸载按各自入口验收。[解包对照](../progress/evidence/m0.5/r78-plugin-manager-package.json) · [复现脚本](../../tools/m0.5/plugin-manager-headless.mjs)

`R-79` 为同一管理入口增加 `--install-bundle SPEC`、`--update-bundle NAME VERSION` 和 `--remove-bundle NAME`，三个操作各自独占一次 `dshr profile` 调用。锁定 Node 原包使用 profile 配置的 pnpm 和 npm 仓库，处理包检查、选择状态、HMR 和失败恢复。来自 npm 仓库的第三方 Bundle 可升级到更高的确切版本。直接命令返回 `application`、`changed`、`stage` 及适用的错误码、重启原因和 pnpm 日志路径。升级结果还包含 `from`、`to`、`step` 及适用的 `restore`。`failed` 和 `cancelled` 返回退出码 1。原包在无 HMR 且目标仍活动时返回 `stop-profile`。模型工具保留锁定定义，安装与卸载沿用单次审批。`updateBundle` 通过直接管理命令调用。[解包生命周期对照](../progress/evidence/m0.5/r79-plugin-lifecycle-package.json) · [复现脚本](../../tools/m0.5/plugin-manager-lifecycle.mjs)

`R-57` 在 Windows Rust CLI 根会话支持 `team_task_create`、`team_task_list`、`team_task_get` 和 `team_task_update`。用 `--allow-tool` 逐项选择。已授权且为新建根会话时，显式 profile 的 `agent-team.config.defaultEnabled: true` 启用团队模式。已有会话沿用 v4 日志中的模式。锁定 Node 原包按会话状态提供工具声明与团队提示，每次派发重新核对工具可用性。任务规则与版本冲突由原包处理。Rust 只在活动会话提交与当前工具调用相符的单条任务事件，并核对版本与回执游标。支持原包普通工具执行器。子代理调用继续按原包宿主验收。[Windows 解包对照](../progress/evidence/m0.5/team-headless-package-proof.json)

`R-59` 在 Windows Rust CLI 的根会话可逐项授权锁定原包的 `list_agents` 和 `wait_agent`。`list_agents` 由原包读取同一棵已发布的子代理树，遵循原包的可续跑成员显示规则。`wait_agent` 默认等待 30 秒，参数接受 10 秒到 1 小时。Rust 接收单次、绑定会话与工具调用的读取请求，提交单次委托的完成通知后才向原包提供已入队消息的 ID。等待工具本身不领取消息，下一模型步按 Rust 会话日志投递。超时、取消或工具拒绝时沿用已提交的会话状态。当前支持根会话内的上述两项控制。连续消息和由父代理单独中断子代理的入口继续验收。[Windows 解包对照](../progress/evidence/m0.5/subagent-control-package-proof.json)

`R-60` 在 Windows 根会话启用 `send_message` 或已在 profile 开启的 `interrupt_agent` 时，新建的标准一层子会话支持续跑。锁定 Node 原包负责工具声明、参数校验、目标名称解析和结果呈现。Rust 核对当前调用和直接父子关系，持有子会话写入权和取消信号。活动子会话在输入检查点写入消息，只有确认持久化后才返回送达回执。超过 8 秒仍未开始写入的在途请求可撤回。空闲子会话可重开并开始新回合，沿用已保存的模型与文件权限，工具授权取保存范围和当前父会话授权的交集。中断停止目标回合，保留尚未领取的已确认输入。范围限于具备所支持的字面模型路由、工具授权表和委托权限记录的标准直接子会话。只授权原有委托工具时沿用单次路径。[日志规格 SL-64](0002-session-log.md#可续跑子会话与消息) · [解包对照](../progress/evidence/m0.5/subagent-message-package-proof.json)

工作流和显式 PTC 执行器在 Node 宿主的完整回合产生 v4 事件。PTC 的内嵌派发位于活动回合及其工具调用内。Rust 可以在原包结算后续写同一份 Zstandard 日志，原包再次读回的既有事件保持一致。`workflow` 和 `run_code` 的 Rust Headless 派发继续验收。[解包与回退证据](../progress/evidence/m0.5/team-workflow-package-proof.json)

`R-63` 在 Windows 根会话显式授权 `workflow`，使用锁定版前台工具、`workflow-ptc` 和独立调用模式的 Node PTC。在只读或工作区写入模式下，Rust 绑定当次工具和会话、工作目录及文件权限。Node 原包负责脚本解释、子任务编排和结果呈现，Rust 负责创建和取消一层子会话、继承父会话工具授权并提供子结果。子任务使用当前 DeepSeek 模型路由和文本输出。原包向 Rust 提交已结算的生命周期事件，Rust 按工具调用、子会话 ID 及 v4 顺序验证后持久化。取消结束本次程序和子任务。单次兼容调用上限为 10 分钟。后台工作流、自定义子模型、结构化子任务输出和 `run_code` 继续验收。[行为对照用例](../../tools/m0.5/workflow-headless.mjs) · [Rust 调度](../../crates/agent-core/src/workflow_cli.rs)

`R-65` 从 Windows 根会话显式授权 `run_code`，面向锁定版 Node PTC 的独立调用模式。模型直接调用 `run_code`，已授权的原包团队任务工具通过原版 SDK 在程序内调用。Rust 绑定根调用、会话、当前工作目录及只读或工作区写入权限，并验证内嵌派发、任务板变更和结果的 v4 事件。未授权的内嵌工具不进入 SDK，程序权限提升被拒绝。常驻程序和其他内嵌工具组合继续验收。[日志规格 SL-66](0002-session-log.md) · [解包和官方对照](../progress/evidence/m0.5/r65-ptc-official-ab.json)

`R-66` 支持前台 `workflow` 的结构化子结果。原包核对 `agent(..., {schema})` 属于锁定版对象 schema 子集。Rust 向当前子会话注册 `structured_output` 并校验调用参数。无效参数允许模型重试。成功结果耐久提交后结束子回合，同一模型响应中剩余调用按原包拒绝规则结算。只有完成回合的已提交结构化值交给原包工作流。未提交有效对象的子任务以失败收尾，工作流收到 `null`。[日志规格 SL-67](0002-session-log.md#前台工作流记录) · [锁定版对照](../progress/evidence/m0.5/r66-structured-workflow-official-ab.json)

原包文件工具和 `todo_write` 从 Rust 装配的 profile 读取 `system-prompt`、`tools`、`tool-executor-native` 和可选 `timeout-policy` 的启用状态与字面配置。必需依赖禁用时在执行工具前报出条目 ID。兼容执行器在原包激活时核验锁定包版本及原包声明的服务。[启动诊断对照](../progress/evidence/m0.5/fs-read-activation.json)

标准 npm 布局和锁定版工具依赖配置下，Rust 先核对包清单并注册从原包导出的文件工具参数与描述。启用的原包 `glob`、`grep`、`read`、`write`、`edit` 和 `working_directory` 共享一个执行器，在首次获授权并需原包处理的调用时启动。启动后逐项核对真实 schema，核验通过才派发原包处理。`glob` 和 `grep` 在路径与参数核验后可并行采集 ripgrep 结果。未调用或被工具权限拒绝的路径无需创建该 Node 进程。遇到自定义依赖配置或包布局时，继续在回合前用原版装配校验。Node 启动失败或原包导入错误发生在实际激活时。[延迟启动对照](../progress/evidence/m0.5/file-tool-startup-interop.json)

#### 后台工作流基线与接入要求

锁定版后台 `workflow` 先登记运行和 `workflow-*` 作业，再向模型返回作业 ID。子会话能在父会话的下一次模型请求期间启动。`job_list` 使用与 PowerShell 相同的会话注册表。`job_output` 等待后返回一次结果，后续读取只返回新输出。无人等待的完成结果通过下一步通知投递。`job_kill` 取消进行中的子模型请求，并以 `cause: kill` 持久化。[官方五项对照](../progress/evidence/m0.5/workflow-background-stock.json)

官方 CLI 退出时先提交父回合终态。有界的子模型响应返回后，父作业以 `cause: teardown` 和 `status: killed` 结算，子回合可能已完成。锁定版在这一用例可直接记录取消的 `run-end`。阻塞响应的独立试验耗尽 24 秒看门狗，日志只到父 `turn/end`，进程树随后被测试器回收。[有界退出](../progress/evidence/m0.5/workflow-background-stock.json) · [阻塞退出观测](../progress/evidence/m0.5/workflow-background-stock-stalled.json)

`R-69` Windows CLI 同时授权 `workflow` 和至少一个 `job_*` 工具时，在标准只读或工作区写入模式下公开原包的 `run_in_background` 参数。`enableRunInBackground: false` 保持前台模式。同一配置仍可省略该参数执行前台 `workflow`。Node 原包提供工作流编排、共享作业注册表、消费游标和完成通知。Rust 在获准的根工具调用内绑定父会话、工作目录、文件权限和父模型路由，负责创建和取消子会话。作业仅在当前 CLI 实例的会话存活期间可查询。回收时先完成父回合，再取消并等待 Rust 子任务结束，写出可由锁定版读回的工作流及作业终态。解包版的阻塞响应对照验证了子模型连接关闭和过程有界。[行为用例](../../tools/m0.5/workflow-background-headless.mjs) · [解包证据](../progress/evidence/m0.5/r69-workflow-background-official.json)

`R-72` 前台和后台 `workflow` 接受锁定原包 `agent(prompt, { model, provider })` 中的模型选项。省略选项或明确选择父会话的同一提供方和模型时，Rust 保留父请求的有效推理档位和模型参数。切换当前 DeepSeek API Key 提供方中的模型时，Rust 用已有 `llm-deepseek` 配置和目标模型目录解析适配器默认推理档位、上下文窗口及输出上限。根会话的模型设置继续用于后续父请求。提供方未接入时，Rust 结算该子会话为失败，原包工作流取得 `null`，子会话不会向外发起模型请求。已支持路由保留标准 v4 请求头及模型上下文。未接入的路由写入失败回合，官方还会写入尝试选择的请求头。现有实现覆盖 `deepseek-official` API Key 路径。其他提供方的兼容继续验收。[行为用例](../../tools/m0.5/workflow-model-headless.mjs)

`R-73` 在 Windows 根会话的独立 `run_code` 中，可以分别用 `--allow-tool read`、`--allow-tool write`、`--allow-tool edit` 启用文本文件绑定。模型调用 `run_code`，程序使用原包 SDK 和文件工具声明。Rust 绑定内嵌调用的 ID、参数、工作目录和权限，使用自身的文件服务。写入或编辑要求当前会话为 `workspace-write`。启用 `fs-observation-policy` 后，修改已有文件须先读取对应版本。并行读取各用自己的文件句柄和参数。内嵌请求提升权限返回 `SANDBOX_ESCALATION_UNAVAILABLE`。程序拿到原包的结构化结果，v4 日志保留内嵌派发，锁定原版可读回并续跑。[日志规格 SL-66](0002-session-log.md) · [解包对照](../progress/evidence/m0.5/r73-ptc-files-official.json)

`R-82` 在锁定依赖齐全、标准独立程序配置且绑定仅为获准的文本文件工具时，默认由 Rust 生成 `run_code` 声明及 SDK 提示。程序获准派发并核对当前工作目录后，按需启动原包宿主，核对声明与提示，再执行 JavaScript。程序日志通过 Rust 的 v4 写入租约确认，精简宿主仅装配执行需要的服务。同一回合中的重复调用复用已验证的 Worker。自定义 PTC、非默认读取行数和团队绑定继续在首个模型请求前装配。可在同一会话用 `--ptc-startup eager` 恢复完整装配。声明不一致时拒绝执行当前程序，已执行的程序按同一后端结算。[解包对照](../progress/evidence/m0.5/r82-ptc-startup-package-ab.json)

`R-74` 在没有 Node Worker 时默认用 Rust 执行标准只读前台 `pwsh`，已有 Worker 时复用原包。通过 `--shell-tool-backend rust|dsh` 覆盖标准只读前台选路。Rust 使用现有的 Windows 受限令牌和 Job。工具声明、工作目录、管理的 `DSH_*` 环境、stdout／stderr、超时和结果元数据按锁定原包对照。取消和超时回收整个 Job。原包继续负责工作区写入、后台作业、自定义配置及显式选择原包的调用。在启动目标进程前完成选路。Rust 路径启动后按本次结果结算。[解包行为](../progress/evidence/m0.5/r74-pwsh-package-proof.json) · [同构建性能](../progress/evidence/m0.5/r74-pwsh-auto-ab.json)

`R-80` 将标准前台 `workspace-write` 纳入同一选路。Rust 使用 Windows 受限令牌及 Job，在物理工作区建立与锁定原包兼容的写入授权，为每个活动会话和工作区提供独立的私有临时目录。多次命令共享本会话的临时目录，正常关闭或取消后收回其授权并清除目录。工作区授权沿用原版的复用方式。Rust Core 仍裁定会话模式及单次审批。已有共享 Worker、自定义配置、后台作业及需要原包诊断的临时根继续按原包规则运行。`--shell-tool-backend dsh` 可在同一个会话切回原包工具。[解包行为](../progress/evidence/m0.5/r80-pwsh-native-write-package.json) · [正式基准](../progress/evidence/m0.5/r80-pwsh-native-write-package-ab.json)

原包 Worker 在一次 IPC 请求内按顺序发送并确认回调，请求结束后回调失效。后台操作保留启动工作流时的会话和根调用标识，由当前有效的 IPC 请求接收。父模型生成期间，Rust 可用轮询推进已获准的后台子任务。并发回调和旧请求重放由宿主专项测试验证。[前台工作流回归](../progress/evidence/m0.5/workflow-scoped-callback-foreground.json) · [PowerShell 作业回归](../progress/evidence/m0.5/workflow-scoped-callback-shell-jobs.json)

### M0.3 原包工具接入

Windows `dshr run --dsh-tools` 默认注册原版 `todo_write`。`--todo-backend dsh` 配合 `--allow-tool todo_write` 也可注册原包并授权。缺少显式授权时返回 `TOOL_DENIED`，工具体停在 Rust 侧授权检查。`dshProfile` 提供启用状态和字面配置，`tool-todo.config.allowParallelInProgress` 由原版执行器应用。Rust Cordis 等待 `sessions` 和 `sessionProjections` 的就绪回执，再装载工具组。Node 按需导入锁定包，同一 `run` 内复用一个进程。撤销依赖时先清除注册，再卸载原包。连接恢复重新登记一代工具，历史调用保持原状。[工具组实现](../../crates/plugin-host/src/tools.rs) · [调用路径](../../crates/agent-core/src/agent.rs)

标准 npm 布局和共享依赖配置下，Windows CLI 从锁定版原包生成的 schema 注册 `todo_write`。两个 `allowParallelInProgress` 值各用原包对应的工具描述。首次获授权调用时启动 Node 执行器，每次激活和重连都先核对实际 schema 再执行工具。未调用或只有拒绝调用时无需启动该进程。自定义共享依赖或非标准包布局仍在回合前通过原包验证。[按需启动对照](../progress/evidence/m0.5/todo-tool-startup-interop.json)

同一次 `dshr run` 内，原包文件工具和 `todo_write` 共用一个 Node 进程。两组保留独立的 Cordis 上下文、工具注册和回调范围。各自在首次需要时挂载。进程终止后，两组旧注册失效，下一次获授权调用启动新进程并按需重挂。Rust 的已提交工具事件保留，后续调用从权威日志恢复其所需状态。[同配置对照与进程恢复](../progress/evidence/m0.5/mixed-tool-worker-interop.json)

选择原包文件技能时复用同一个按需进程。Rust 在发现技能文件或需要重建已有技能目录时挂载技能组，也可在首次获授权的显式调用时挂载。各组保留自己的 Cordis 上下文、工具定义和请求回调。技能适配器随首次挂载请求传入，挂载完成校验原包定义。进程退出后各组在下一次使用时重挂，Rust 已提交的技能目录和结果继续有效。[共享进程与重启对照](../progress/evidence/m0.5/cli-shared-skills-cold.json)

Rust 先记 `tool/call`，再提交原包发出的 `todo/write`，最后记 `tool/result` 并回填模型。Tool IPC 绑定服务代、确切的会话和调用 ID，结果必须与回调提交的事件一致。取消时中止在途请求，执行器进程随请求失效。若请求已跨边界而结果未知，持久化的 `tool/result` 使用 `TOOL_OUTCOME_UNKNOWN`。

同一次打开的 Rust 会话和同一工具服务代可复用已确认的工具历史。第一次发送完整会话，后续发送从上次确认游标开始的事件。Node 保留一份日志，并使用原版恢复 API 构建活 Session，保留原始序号、时间和引用。连接变化或确认失败会使游标失效。执行器退出后，下一次通过授权的工具调用重建执行器、发送完整会话并执行本次调用。通用工具和常驻的 JS 会话对象按 `R-02`、`C-02`、`P-01` 继续验收。[会话日志](0002-session-log.md#js-会话事件提交)

### M0.4 原生待办

`--allow-tool todo_write` 在标准 Windows CLI 配置下注册并授权 Rust 工具。JSON profile 的 `plugins.tool-todo` 接受 `rust` 或 `dsh`。显式 `--todo-backend` 优先，其次是 `--dsh-tools` 选择原包，再次是 profile。默认选择 Rust，定制原包依赖时由 Node 承载。显式要求 Rust 且配置超出已验证依赖范围时返回可定位错误。

Rust 复用固定版本原包导出的模型 schema 和 `allowParallelInProgress` 配置。输入依原包顺序校验，去除 ECMAScript 定义的首尾空白后拒绝空内容与重复项。合法列表经当前工具调用提交 `todo/write`，覆盖原有列表并把计数作为工具结果回填模型。拒绝、校验失败和提交前取消均不写待办事件。两种实现使用同一会话历史。[互操作证据](../progress/evidence/m0.5/todo-native-interop.json)

### M0.4 文件搜索

Windows CLI 的 `glob` 和 `grep` 由 Rust 注册、授权、执行并持久化结果。`--fs-search` 注册工具，仍须分别授予 `--allow-tool glob` 或 `--allow-tool grep`。授予任一个名称也会注册该工具组。Rust 使用锁定 DSH 所带的 ripgrep 作为搜索引擎。可指定 `--dsh-install` 读取安装目录里的版本，也可将同一可执行文件命名为 `dshr-rg.exe` 放在 CLI 旁。模型参数进入固定 argv，不经 shell。目标相对于会话工作区解析，指向工作区外的目录联接和路径返回 `SEARCH_PATH_DENIED`。启动失败、非法模式、超过原始输出上限、无匹配及超时在 `tool/result` 中保留可区分结果。

适用的 `tool-fs-search` 字面配置沿用原版。`glob` 使用隐藏、忽略和版本控制目录的原版规则，结果按修改时间。`grep` 使用相同的正则语法和过滤条件。两项均持久化模型可见文本及结构化搜索元数据。

超过匹配数量展示上限时，两端把完整排序列表或分组匹配写入本地 UTF-8 文件，行预览继续遵守字节上限。默认位置是项目数据目录的 `search-results` 子目录。`spill-local` 条目的字面 `root` 可指定位置，禁用该条目时保留原版缩小搜索范围的提示。存储失败也返回该提示和原预览。原始 ripgrep 输出超限仍返回 `SEARCH_RAW_OUTPUT_OVERFLOW`。结果文件采用原版 `session-<会话 ID 的 SHA-256 前 12 位>` 目录和随机独占文件名。经授权的 `grep` 可用当前会话已提交的搜索结果中的完整路径检索文件。共享存储根目录时，各 profile 仍须具有对应的已提交工具事件。直接工具返回的文本另按 `R-33` 应用通用预算。[原包文件与路径对照](../progress/evidence/m0.5/fs-search-spill.json) · [两种搜索后端的通用预算](../progress/evidence/m0.5/spill-policy-search-regression.json)

JSON profile 的 `plugins.tool-fs-search` 接受 `rust` 或 `dsh`，默认 `rust`，CLI 的 `--search-backend` 优先。`dsh` 从锁定安装目录载入未修改的搜索插件，使用其工具描述、执行阶段和结果格式化。两个后端都由 Rust 控制授权、工作区校验、ripgrep 启动、输出上限、超时和回收。原包在 Node 内使用一次性的 subprocess 适配器读取 Rust 捕获的输出，IPC 校验调用 ID 和参数。结果可分块返回。

搜索从会话最后一条 `working-directory/change` 读取当前目录。记录须为绝对路径，初始工作区仍是普通文件的授权边界。相对目标在当前目录内解析，允许访问边界内的同级目录。记录目录在工作区内且已消失时，提交恢复事件和下一步骤的通知。记录目录越界时拒绝调用并保留原历史。[原包切换与目录验收](../progress/evidence/m0.5/fs-search-profile.json)

### M0.4 文件读取

`--fs-read` 注册 `read`。`--allow-tool read` 同时注册与授权。JSON profile 的 `plugins.tool-fs` 选择文本读取后端，接受 `rust` 或 `dsh`，默认 `rust`。`--read-backend` 可覆盖本次选择。两端兼容字面配置 `readLimit`、`readMaxLineLength` 和 `readMaxBytes`。Rust 路径使用固定大小的输入分块，原包路径遵循 `readStreamMinSize`。

两端按当前会话工作目录校验普通文件目标，核验打开后的 Windows 路径，按打开时的长度读取一个经授权的 Rust 句柄。调用结束或取消后释放。同一会话可读取已提交的搜索结果中的溢出文件。越界和未授权分别返回 `FS_SANDBOX_DENIED` 和 `TOOL_DENIED`。

两端保留 UTF-8 校验、BOM、CRLF、精确总行数、行窗口、内容字节上限及原版语言标记。截断行时产生的孤立 UTF-16 代理项写为 Unicode 替换字符。Windows CLI 的搜索和读取默认可在无 Node 的环境组合同一回合。切回原包时，搜索和 `read` 可以共用一个兼容进程。`apply_patch` 继续验收。[文件读取对照](../progress/evidence/m0.5/fs-read-native.json)

`R-26` 通过 `--allow-tool read_image` 注册并授权。工具要求影像输入路由，从会话工作区内已授权的物理句柄直接读取。只读模式可用，越界目标及 junction 拒绝。标准 PNG、JPEG 和 WebP 沿用 R-23 的 Rust 接纳。GIF、需归一化和自定义附件配置可用锁定版附件原包，原包只收到已读的图片字节。工具结果按原包形态保存一块文本和一块持久图片引用，并关联原调用 ID。

DeepSeek Messages 在工具结果内按 R-21 内联图像，或按 R-27 使用 `file_id`。回填保留图片提示，Rust 请求省略 DSH Home 里归一化对象的本机路径。验证覆盖同一 DSH Home 下双向续写、模型图片字节、无 Node、原包归一化、越界、格式不符及未授权拒绝。[解包对照](../progress/evidence/m0.5/tool-fs-read-image-package-proof.json) · [Files 回填](../progress/evidence/m0.5/deepseek-files-package-proof.json)

### M0.4 文件写入和编辑

Windows CLI 可用 `--fs-write` 或 `--fs-edit` 注册工具。`--allow-tool write`、`--allow-tool edit` 同时注册并授权。标准依赖配置默认用 Rust，沿用锁定版原包的 schema、参数校验、结果文本和差异元数据。`--mutation-backend dsh` 以 Node 和锁定安装目录在同一工作区、数据目录和会话中继续运行原包。定制依赖配置保留原包路径，显式强制 Rust 返回配置错误。profile 禁用 `tool-fs` 或对应工具时，CLI 在调用前报错。

Rust 从会话的当前工作目录解析模型参数，按初始工作区限定授权，拒绝访问活跃会话数据根、重解析点、备用数据流和设备名。Rust 持有工作区和下级目录的句柄，在目标所在目录准备完整 UTF-8 内容，核验目标版本后以同目录重命名提交。`write` 可创建中间目录，`edit` 只对已有文本执行字面替换。发布前取消时不会提交文件内容。已发布但结果丢失时，记录 `TOOL_OUTCOME_UNKNOWN` 并禁止自动重试。[Windows 文件打开](https://learn.microsoft.com/windows/win32/api/winternl/nf-winternl-ntcreatefile) · [Windows 文件重命名](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)

Rust 路径在文件发布之前生成工具结果。diff 沿用原包每块三行上下文、重叠块合并、纯插入旧侧为 `null`、保留文件末尾换行变化的规则。原包回退路径通过分块 IPC 传送写入结果及有限的写入前文本。两端持久化工具文本、错误及 diff 元数据。启用 `fs-observation-policy` 时，两种路径均执行 R-43 的观察检查。[原生与回退验证](../progress/evidence/m0.5/fs-mutation-native.json) · [观察策略验证](../progress/evidence/m0.5/fs-observation-package-proof.json)

### M0.4 工作目录工具

Windows CLI 通过 `--fs-working-directory` 注册 `working_directory`，用 `--allow-tool working_directory` 同时注册和授权。标准工具依赖默认走 Rust，使用锁定原包提取的 schema，并按原版校验参数、输出结果和错误。标准路径可在空 `PATH` 下运行。`--working-directory-backend dsh --dsh-install` 可在同一会话上切回原包。定制工具依赖默认走原包，显式要求 Rust 时返回诊断。若使用 DSH profile，Rust 校验 `tool-working-directory` 和 `working-directory` 启用状态及字面配置。`working-directory.defaultDirectory` 可提供无会话头目录时的绝对默认路径。

原包回调需校验会话、工具调用及 `cd` 参数。两种后端共用 Rust 目录解析和状态写入。查询核验当前目录，切换在其基础上解析相对路径。初始工作区限制目标的实际路径，越界绝对路径、相对路径和目录联接返回 `FS_SANDBOX_DENIED`。目录不存在或目标为文件时返回 `WORKING_DIRECTORY_NOT_FOUND`。目录实际变更后，Rust 通过 `SL-37` 提交会话状态和下一步模型通知。锁定包的系统提示装配钩子和自定义目录访问钩子继续按兼容清单验收。[行为、回退及边界对照](../progress/evidence/m0.5/native-working-directory-interop.json)

## 数据和权限边界

Rust Core 持有会话与授权的权威状态。Node 宿主发生异常时，Core 结束该宿主的在途请求并呈现可恢复的错误，恢复后按插件标识重建注册。带副作用的未知结果由用户确认后重试。IPC 使用非公开的本地通道，GPUI 主线程只应用视图状态和处理交互，插件加载与 I/O 在后台运行。

进程隔离提供故障边界。具有 Node 进程权限的第三方包应视为有权访问该进程可访问的资源。权限模型记录进程实际可访问的目录、网络和凭据，区分经 Core 代理授权的能力和插件环境的权限。Web 兼容面板仅获得该插件和当前视图需要的消息接口。
