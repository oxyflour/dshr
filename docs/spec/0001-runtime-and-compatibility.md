# 运行时与 DSH 兼容规格草案

`S-0001` · `0.123-draft` · `draft`

适用于 M0 的 Rust Core 与 DSH 后端兼容，以及 M1 的桌面兼容。M2 将另立原生模块规格，沿用本文件中已经验证的能力与回归用例。[框架提案](../proposal/0001-framework-direction.md) · [M0 性能优先提案](../proposal/0004-m0-performance-first.md) · [里程碑计划](../plan/roadmap.md)

## 基线和兼容矩阵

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

### 验收要求

| 编号 | 要求 | 验证方法 |
| --- | --- | --- |
| `R-01` | Rust Core 提供会话创建、流式回合、工具调用、停止和历史恢复。CLI 和 Desktop 通过同一 Core 接口消费事件。稳定事件包含会话 ID、回合或调用 ID 和会话内递增序号。 | 用脚本化模型跑通两个回合及关闭重开，从相同事件重放得到相同会话视图。覆盖取消、重复或迟到结果及断点续读。 |
| `R-02` | Rust Core 统一处理受保护工具调用的授权。桥接请求带 profile 与会话上下文，审批、拒绝和取消有可区分结果。 | 对允许和拒绝各运行一条流程，断言实际副作用及事件。以临时工作区覆盖超时和调用方断开。将已存只读会话交给 Rust，核对拒绝结果、文件未变化及历史保留。[原版 Headless 权限基线](../progress/evidence/m0.5/headless-permission-baseline.json) |
| `C-01` | 目标 profile 能解析固定版本的包、bundle manifest 和有序补丁，按上游语义启动。缺失包、版本不符或依赖就绪失败时返回可定位的错误。 | 与官方 DSH 对照有效插件图，用真实包及覆盖默认配置的 profile 验证安装/加载和诊断。 |
| `C-02` | 支持范围内的原包能加载、等待注入、注册工具或事件、执行并释放资源。跨 IPC 的请求支持版本协商、超时和取消。必要的同步服务约定由兼容宿主在进程内保持。 | 实测目标列表中至少一个未修改的上游后端插件，覆盖依赖缺失、调用、停止、卸载、重载和兼容宿主重启，检查重复注册和未结束请求。 |
| `C-03` | 迁移中的 Rust 模块与上游实现以同一功能 ID 映射。同一 profile 一次启用一个实现，切换后读入既有配置和测试数据，启动失败附可定位错误。 | 对每个迁移模块跑成对用例。用升级前样本验证配置与历史，执行一次切回。由项目自有数据目录承载运行数据，历史导入用副本验证。 |
| `P-01` | M0 默认混合 profile 依据功能对照和可重复的收益选择原生实现。保留项由 Node 运行原包。离线主流程若无 JS 依赖，可在不启动 Node 的情况下执行。 | 分别对照锁定 CLI 与混合 CLI 的冷启动和常驻场景。复用同一数据和模型回包。记录完整进程树资源、IPC 与原始样本，并用真实模型补做端到端验证。 |
| `D-01` | 桌面以固定的官方 Desktop 构建为参照，支持工作区切换、会话创建和恢复、流式对话、工具审批、插件管理及设置。交互清单包含键盘、中文输入法、错误路径和退出重开。 | 对照上下游各跑同一组流程，记录行为、入口、状态与截图。将差异链接到已批准的规格变更。 |
| `D-02` | 对验收平台上可启用的 Desktop 随包插件，Host 完成能力调用，Client 在规定的 GPUI 或 Web 入口完成渲染、交互、会话切换及卸载。用户能看到缺失依赖或未支持原因。 | 至少用一个真实的宿主与客户端配对插件验证，随后逐项跑矩阵。启用、禁用、更新或卸载后核验可见状态及重启结果。 |

`P-01` 的 R-75 Windows 解包证据覆盖固定模型下的冷启动、千轮续跑、标准 HTML 表格和混合工具链。千轮对照核对 32 次短读、33 次请求和锁定原包读回。真实 `deepseek-flash` 的独立验收覆盖流式文本、关闭后恢复下一回合以及锁定原包读回。真实验收使用空工作区和纯合成文本。[同机对照与诊断](../progress/m0-performance.md#r-75-千轮续跑与真实模型验收) · [真实模型证据](../progress/evidence/m0.5/r75-preview-text-live.json)

R-83 是按性能优先提案验收的 M0 Windows x64 构建。解包复验 R-01、R-02、C-01 至 C-03 和 P-01，核对 101 个锁定条目的配置及证据。兼容清单逐项注明启用条件、执行位置和已知差异。[M0 验收记录](../progress/m0.md#m0-windows-x64-验收) · [最终性能对照](../progress/m0-performance.md#m0-windows-x64-整程对照)

`C-03` 的独立会话回退使用 `dshr export-headless` 生成数据副本。在两种 v4 编码下，旧 Rust 会话的副本可用锁定版 Headless 续写，再由 Rust 重开并继续请求模型。新建 Rust 会话带官方所需的受保护系统消息头，可直接从副本续跑。源日志缺头时直接在官方 Headless 续写会损坏后续读回，使用导出命令补头。支持范围及拒绝条件见 `SL-38`。[会话导出合同](0002-session-log.md#导出独立会话给官方-headless) · [原始问题](../progress/evidence/m0.5/headless-no-system-head.json) · [双向续跑实测](../progress/evidence/m0.5/headless-resume-interop.json)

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
| `C-12` | Windows 的 `dshr headless` 复用 Rust 模型、工具和会话运行时。接受命令行任务或标准输入，省略 `--session-id` 时生成新 ID。指定 ID 时持有写入租约并检查已存工作区、agent preset 和会话来源。拒绝未知 ID 及直接驱动子会话。 | 对照锁定版官方 Headless 的任务及 stdin、退出码、已有会话接管和非法输入。检查拒绝后无新会话或事件。 |
| `C-13` | `dshr headless --json` 按锁定版协议输出 `session`、状态、已提交的文本与思考、工具派发与追加结果，以及无损的 `final`。步骤用量只在所有尝试均有报告时累计。普通行保留 8 KiB 字符串、32 KiB 整行和 64 层嵌套上限。无法完成的输入或执行使用错误记录或持久化终止原因。 | 固定 Messages 响应，对照官方顺序、内容、用量及退出状态，并将流与本地 v4 日志逐项核对。测试错误、取消和超限输出。 |

`headless` 接受 DSHR 的 `--data-dir`、JSON profile 和显式工具授权。文件权限按 R-24 执行。显式启用审批应答端时按 R-25 增加请求行。子代理树等待及文本模式的即时思考诊断继续验收。`dshr run --json` 保留现有 Core 通知协议。Rust Messages 接口在两种模式下均保留显式报告的零缓存用量，省略未报告的缓存用量。

`R-71` 支持 `headless --add-dir DIR` 的重复绝对目录参数和 `sandbox-policy.config.additionalWritableRoots` 的字面列表。锁定 Headless 表达式从本次启动取得目录。由 profile 覆盖该表达式时，未纳入实际列表的命令行目录在首个模型请求前拒绝。`workspace-write` 下，Rust 在文件操作时核对目录存在及物理路径。无效目录返回 `SANDBOX_INVALID_ROOT`。`read`、`write` 和 `edit` 共用该作用域及原有文件版本校验，Node 原包经 Rust 回调访问。R-25 的一次性批准可绑定额外目录中的绝对文件路径。当前授权来自本次运行参数及 profile，恢复 v4 会话按新运行配置重新计算。Windows PowerShell 继续按进程沙箱授权。[行为用例](../../tools/m0.5/additional-write-roots-headless.mjs)

锁定版 Headless 用 `permission/preset`、`sandbox/mode`、`approval/policy` 持久化当前授权。运行时先应用 `--permission-mode`，再应用显式 `--approval-policy`。续跑省略参数时沿用原值。原版在只读和工作区可写模式都声明 `write`。只读调用返回工具错误并保留文件，切回工作区可写后同一工具可修改工作区文件。[锁定版证据](../progress/evidence/m0.5/headless-permission-baseline.json)

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `R-24` | Windows `run` 和 `headless` 支持 `--permission-mode PRESET` 及 `--approval-policy ask\|never`。标准 preset 支持 `read-only` 和 `workspace-write`。已选 DSH profile 的 `permission.config.presets` 可定义字面命名项并替换整个目录。新会话先采用 `defaultPreset`，省略时采用按原包键顺序首个匹配当前 sandbox 和审批默认值的项。再应用显式 preset，最后应用显式审批策略。续跑保留已记录的权限，同权限别名的切换单独记录名称。只读会话继续声明已授权的 `write`、`edit`，Core 在调用文件工具后端前返回 `FS_SANDBOX_DENIED`。扩大文件权限的请求按 `never` 记录 `rejected`，按无应答端的 `ask` 记录 `unavailable`。工作区限制继续生效。 | 比较原版和 Rust 的默认选择、别名、覆盖顺序、重启和会话往返。逐项核对原始历史前缀、权限事件、工具声明、拒绝类别、Node 启动次数和实际文件内容。[标准权限往返](../progress/evidence/m0.5/session-permission-package-proof.json) · [自定义 preset 对照](../progress/evidence/m0.5/custom-permission-package-proof.json) |
| `R-25` | Windows `run` 与 `headless` 可用 `--approval-stdio` 选择实际应答端。任务从命令行提供。控制台展示工具、绝对目标及理由，A 批准一次、D 拒绝、Esc 撤回。管道模式加 `--json`，在标准输出发送 `approval_request`，标准输入用同一请求 ID 回复 `allow-once`、`rejected` 或 `cancelled`。每行回复最多 4 KiB。Core 在一次性的 `allowed-once` 持久化后才调用文件工具。授权仅作用于已注册、已获工具授权的这次 `write` 或 `edit`，绝对目标须位于会话工作区或 R-71 中显式授予的额外目录。迟到的其他请求回复不能授予当前调用。断开或无效回复记为 `unavailable`，回合取消或超时记为 `cancelled`。 | 核对原包审批服务的允许、拒绝、策略短路和晚回复语义。用真实控制台输入及标准流验证允许、重放、拒绝、取消、超时、断开、无效回复、越界和目录变化，原包逐条读回审计。[标准流用例](../progress/evidence/m0.5/approval-stdio-interop.json) · [控制台](../progress/evidence/m0.5/approval-console-proof.json) |

动态 `auto` 需要原版 runner 中启用的审核集成。锁定版官方 Headless 默认配置和 DSHR 都会拒绝 `auto`，且在发起模型请求之前退出。显式 `danger-full-access` 使用原版 runner。与配置联动的模型提示、Shell 及其他工具的审批继续按 R-02 验收。[默认配置的实测](../progress/evidence/m0.5/custom-permission-auto-availability.json)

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

本地标准输入输出协议为 `1`，单请求串行，回执校验版本与 ID，每条报文上限 8 MiB，大快照分块。帧以 LF 分隔，JSON 文本中的 U+2028 和 U+2029 保留在同一帧。调用超时或尝试中途被取消时关闭该 Worker，迟到结果随旧连接失效。未修改的 JS `session-title` 保留同步 waterfall 和对象身份。`dshr title` 还原活 Session，操作的真实 `session/event` 经反向 `session/flush` 回调进入 Rust 所持写入句柄，落盘后逐项确认。[执行器实现](../../crates/plugin-host/src/executor.rs) · [JS 接入](../../crates/plugin-host/src/executor.mjs)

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
