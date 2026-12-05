# M0 内置后端迁移计划

`done` · 2026-12-05 · Windows x64 · [M0 路线图](roadmap.md#m0-rust-core-与-dsh-内置后端插件) · [收尾复核](../progress/m0.md#m0-windows-x64-收尾复核) · [R-83 验收](../progress/m0.md#m0-windows-x64-验收)

`session-persistence-jsonl` 已有原生实现。后续按锁定版 DSH `0.2.2-rc.5` 同机对照的收益安排原生迁移。101 个配置条目继续记录启用条件、默认执行位置和兼容证据。[性能优先提案](../proposal/0004-m0-performance-first.md) · [逐条兼容清单](m0-native-inventory.md)

## 共享 Cordis 宿主验证

`M0.3-02` · `done` · 按 [P-0002 共享宿主验证切片](../proposal/0002-rust-cordis-runtime.md#共享宿主验证切片) 和 [C-14](../spec/0001-runtime-and-compatibility.md#共享-cordis-宿主验证) 接入 Rust Headless。共享 Loader、工具授权和 `agent/pre-step` 通过锁定版 DSH 对照。覆盖同一活 Session、拒绝、禁用、退出回收和默认路径。[验收记录](../progress/m0.md#m03-共享-cordis-宿主对照)

`M0.3-03` · `done` · 基于 `M0.3-02` 交付 [C-15](../spec/0001-runtime-and-compatibility.md#共享-cordis-宿主验证) 的请求复用、取消和回调。Headless 的同回合工具实测覆盖一个 Worker 内的反序完成、独立取消、迟到回调、v4 提交顺序和不可并发参数。[验收记录](../progress/m0.md#m03-共享-cordis-ipc-多路复用)

`M0.3-04` · `done` · 按 [C-16 至 C-18](../spec/0001-runtime-and-compatibility.md#共享-cordis-宿主验证) 验收同一 Worker 内的父子会话、主模型流以及根会话按现有 Cordis profile 替换驱动和续跑。按需启动复验覆盖正常 `PATH` 的原生路径和插件路径。[跨会话结果](../progress/m0.md#m03-跨会话共享-cordis-worker) · [进程计数及装配复验](../progress/m0.md#m03-共享宿主按需启动)

## R-78 后的实施顺序

| 顺序 | 任务 | 完成条件 |
| --- | --- | --- |
| 0 · done | `M0.3` · 收尾当前 `plugin-manager` 批次 | R-79 在隔离 profile 和本机 npm 仓库对照了安装、升级、卸载、损坏包恢复和独立进程重开。模型安装与卸载沿用 Rust 单次审批和 Node 原包派发。[R-79 解包验收](../progress/evidence/m0.5/r79-plugin-lifecycle-package.json) |
| 1 · done | `M0.5-01` · 确认性能热点 | 用相同 profile、固定模型回包和工具输入，在同一机器对照官方版、混合版和候选版。覆盖无工具冷启动、PowerShell、Web／MCP 混合任务及千轮续跑，记录整程、阶段性能、进程树和 IPC。[最终对照](../progress/m0-performance.md#m0-windows-x64-整程对照) |
| 2 · done | `M0.4-06` · `tool-pwsh` 工作区写入 | R-80 默认标准写入在解包版的七组对照均没有 Node Worker。整程 P50 从同构建原包工具的 2,596 降至 2,274 ms。工作区边界、私有临时目录、取消与回收、单次批准和同会话回退通过。后台作业和自定义配置继续用原包。[解包对照](../progress/m0-performance.md#r-80-标准前台-powershell-写入) |
| 3 · done | `M0.4-06` · MCP 资源标准路径 | R-81 在单个标准旧版协议服务上默认走 Rust。解包验证缓存、扩展字段、权限、取消、stdio、HTTP JSON 与 SSE，以及同一 profile 和会话的后端切换。[解包行为](../progress/evidence/m0.5/r81-mcp-resource-package.json) |
| 4 · done | `M0.4-06` · PTC 标准文件绑定启动 | R-82 在标准文件绑定上由 Rust 公布声明和提示，调用时装配原包。11 对样本中，未调用整程 P50 从 1,375 降到 106 ms，实际调用从 2,154 降到 1,435 ms。已复验取消、持久化和同会话切换。PTC JavaScript 继续用锁定原包。[解包与官方对照](../progress/m0-performance.md#r-82-ptc-标准文件绑定按需装配) |
| 5 · done | `M0.4-06` · 复杂 Web 路径 | R-83 的复杂表格混合任务整程 P50 从 1,285 降到 966 ms。嵌套表格、列表和代码块的模型可见结果通过对照。含隐藏内容的原样 HTML 表格继续由锁定原包处理。[解包对照](../progress/m0-performance.md#r-83-复杂表格原生转换) |
| 6 · done | `M0.5-01` · 交付 M0 Windows x64 | R-83 通过会话、流式对话、工具、取消、重启恢复、原包生命周期、权限和回退验收。101 项记录与锁定 profile 核对一致。交付 ZIP、回退、官方配对基准和真实 DeepSeek 流式续跑记录。[M0 验收](../progress/m0.md#m0-windows-x64-验收) |

`session-persistence-jsonl`、默认 DeepSeek API Key 路由、标准文件和搜索工具、常规 Web 和 MCP 已是 Rust 基线。插件管理、设置、账号、低频团队管理、SQLite 全文检索、PTC 的 JavaScript 执行和现有定制能力继续在需要时由锁定 Node 原包执行。长会话基准继续检查耐久写入和官方续写。

## R-72 后的性能迁移计划

R-75 已交付标准 HTML 表格的 Rust 转换。R-74 的标准只读前台 PowerShell 及 R-73 的 PTC 文本文件调用继续可用。后续按代表性任务的整程收益排原生迁移顺序。Rust 继续持有插件图、工具授权、回合及会话日志，Node 按需执行锁定的原包。[性能基线](../progress/m0-performance.md)

| 顺序 | 任务 | 完成条件 |
| --- | --- | --- |
| 0 · done | `M0.3-01` · `run_code` 内嵌 `read`、`write`、`edit` | R-73 解包版通过结构化结果、文件字节、未授权拒绝、取消和原包日志读回对照。[验收](../progress/m0.md#m03-r73-ptc-文本文件调用) |
| 1 · done | `M0.4-06` · `tool-pwsh` 与 Windows 沙箱装配 | R-74 默认优先省去标准只读前台调用的 Worker 装配。两次调用的同构建整程 P50 由 1,769 降至 1,441 ms。已有 Worker 时复用原包，工作区写入和后台作业沿用原包工具。解包验证了输出、权限、回收和回退。[R-74 对照](../progress/m0-performance.md#r-74-标准只读前台-powershell) |
| 2 · done | `M0.4-06` · 标准 HTML 表格及高频混合链 | R-75 用同一张表对照 Markdown、会话记录及混合整程。21 对的混合链 P50 由 1,326 降到 959 ms，R-75 均为零 Node Worker。复杂结构和超出预算的正文回退已验收。[R-75 对照](../progress/m0-performance.md#r-75-html-表格) |
| 3 · done | `M0.4-05`／`M0.4-06` · 会话恢复、回合调度和 `llm-deepseek` 分段 | R-75 已复测同一千轮历史和 32 次短读。可明确归因的本地耗时以 99 次耐久同步为主，历史投影、请求编码和 SSE 占比较小。保留现有 Rust 持久化边界和默认选路。[千轮续跑分段](../progress/m0-performance.md#r-75-千轮续跑与真实模型验收) |
| 4 · done | `M0.5-01` · 交付 Windows x64 混合版 | R-83 通过里程碑验收。收尾构建从 ZIP 复验按需启动、共享宿主及双后端回退，101 个配置 ID 均有可定位的证据。[收尾复核](../progress/m0.md#m0-windows-x64-收尾复核) · [性能报告](../progress/m0-performance.md#m0-收尾构建复测) |

工作流、PTC 的 JavaScript 执行与常驻环境、低频团队管理、账号与插件管理、SQLite 全文检索以及未覆盖的提供方继续走 Node 原包兼容队列，按实际入口记录适用配置和已知差异。代表性混合任务的收益若集中到这些路径，再调整原生迁移顺序。

基准在同一 Windows 主机使用相同 profile、输入和本机固定模型回包，并复用下文的配对采样口径。同时记录 CLI 冷启动、首条工具、常驻回合的 P50／P95、峰值内存及 Node 启动和 IPC。默认切换要求整程 P50 或 P95 有可复测收益，且行为、权限、取消、官方 v4 读回和同会话回退均通过。

## R-47 后的收尾与性能迁移顺序

`R-47` 设置与 `R-49` 本地插件管理的本批范围已随 Windows x64 试用包发布，沿用锁定 Node 原包。`R-48` 已默认用 Rust 处理满足条件的 Streamable HTTP `mcp-client`。[设置解包对照](../progress/evidence/m0.5/settings-profile-package-proof.json) · [插件管理](../progress/m0.md#m03-本地插件管理) · [MCP 默认选路](../progress/m0.md#m04-mcp-默认选路)

| 顺序 | 任务 | 完成条件 |
| --- | --- | --- |
| 0 · 已收尾 | `tool-goal`、`goal-round-driver` | Windows 试用包已包含 Rust 的模型工具和自动回合。解包覆盖完成、轮数上限、取消、重新授权、请求序列和原包读回。真实 Flash 完成一次自动轮次。[解包证据](../progress/evidence/m0.5/goal-round-rust-package-proof.json) · [发布校验](../progress/evidence/m0.5/windows-preview.json) |
| 已发布 | `M0.4-01` · MCP 默认选路 | `R-48` 在标准 Streamable HTTP 默认使用 Rust，旧版任务声明与原包一致，发现重定向会回收会话再切到原包。已验收混合传输、取消、同会话续跑和完整任务对照。接下来分解千轮续跑与连续工具中的本地成本。[行为与性能](../progress/m0.md#m04-mcp-默认选路) |
| 已发布 | `M0.3` · 本地插件管理 | `R-49` 已在 Windows 解包版对照插件和 Bundle 清单、启停、受保护项、覆盖层和重开。管理 Worker 验证原包 HMR 与定时器生命周期。[发布与证据](../progress/m0.md#m03-本地插件管理) |
| 已收尾 | Streamable HTTP MCP 原生试用 | `R-45` 可在 JSON profile 保存 `plugins.mcp-client: auto`。标准字面直连服务走 Rust，混入 stdio、资源、自动重连或自定义工具依赖时使用锁定原包。命令行可在同一会话覆盖选择。现有 profile 默认沿用原包。[验收及同机基准](../progress/m0.md#m04-mcp-profile-后端选择) |
| 1 · 已发布 | `R-50` · 标准 HTTP `web_fetch` 默认选路 | 标准直连抓取默认用 Rust，HTML 复用原包转换，已支持的其他 Web 配置继续由原包执行。解包验收权限、重定向、取消、超时、自定义配置回退、原包读回和同会话切换。两轮两次纯文本抓取整程 P50 为 641 → 119 ms 和 702 → 117 ms。[运行规格](../spec/0001-runtime-and-compatibility.md) · [发布与验证](../progress/m0.md#m04-web-fetch-默认选路) |
| 2 · 已发布 | `R-51` · 千轮续跑的请求缓冲区 | 沿用工具派发、结果通知及步骤过渡的耐久边界。按已编码历史尺寸初始化 JSON 缓冲区。两轮 1,000 轮加 32 次短读的完整任务 P50 均缩短约 8%，P95 变化方向相反。请求字节、原包日志读回和进程树内存已核对。[解包对照](../progress/m0.md#m04-千轮续跑请求缓冲区) · [R-50 官方对照](../progress/m0.md#m05-r50-官方整程复测) |
| 3 · 已发布 | `R-52` · MCP stdio 显式 Rust 客户端 | 完成 `2025-11-25` 握手、授权、同会话原包切换及启停超时回收。Windows x64 同一解包版的两轮 stdio 整程 P50 为 852 → 288 ms 和 860 → 328 ms。默认继续使用锁定原包，显式 `--mcp-backend rust` 选入。[发布和证据](../progress/m0.md#m04-原生-mcp-stdio-试用) |
| 4 · 已发布 | `R-53` · 前台 PowerShell 按需装配 | 标准前台路径在首次通过权限检查的调用时核对原包声明并装配执行器。授权未用的整程 P50 在两轮分别为 431 → 104 ms 和 418 → 105 ms。解包版通过前台权限、取消、后台作业和原包读回。[发布与官方对照](../progress/m0.md#m04-前台-powershell-按需装配) |
| 5 · 已发布 | `R-54` · MCP stdio 默认选路 | 单个标准 stdio 服务默认使用 Rust 协商，已验收探测即退出、进程回收、动态目录回退和同会话切换。两轮整程 P50 为 800 → 358 ms 和 834 → 393 ms。[发布与官方对照](../progress/m0.md#m04-mcp-stdio-默认选路) |
| 后续 · 已发布 | `R-55` · 标准 HTTP 的 Rust HTML 转换 | 常见文档的转换、截断、持久化和回退已通过锁定原包对照。四次常见 HTML 抓取的整程 P50 从官方 Headless 的 7,826 ms 降至 273 ms，两次抓取的首条工具往返 P50 从 R-54 的约 210 ms 降至 4 ms。[验证与基准](../progress/m0.md#m04-r55-html-原生转换) |
| 后续 · 已发布 | `R-56` · DSH profile 模型连接 | 解包核对具名凭据、明确地址、缺失拒绝、原包读回与标题刷新。官方与 R-56 的无工具冷启动整程 P50 为 7,598 → 242 ms。同配置复测记录了 Web 与 MCP 混用的尾延迟增加。[解包验证与性能](../progress/m0.md#m03-r56-模型连接) |
| 6 · 已发布 | `R-57` · 根会话团队任务板 | Rust Headless 从活动根会话授权派发四个原包工具。解包对照模型声明、任务依赖和冲突、权限、取消与重启读回。下一批转向同机性能剖析。[解包对照](../progress/evidence/m0.5/team-headless-package-proof.json) |
| 7 · 已收尾 | 交付混合版试用和性能报告 | R-72 Windows x64 ZIP 已交付 DeepSeek 工作流子模型，有锁定官方行为和性能对照。已回归前台结构化、后台作业及模型请求边界。[最终验收](../progress/m0.md#m0-windows-x64-收尾复核) |
| 8 · 已发布 | `R-58` · 标准 HTTP 和 stdio MCP 组合 | 含一个标准 stdio 服务的混合 profile 默认走 Rust。解包验收启动失败、动态目录、重定向回退、取消、同会话切换和进程回收。同包两轮整程 P50 为 770 → 385 ms 和 870 → 465 ms。[验收及基准](../progress/m0.md#m04-r58-mcp-混合传输默认选路) |
| 9 · 已发布 | `R-59` · 根会话子代理查询与等待 | 原包查询与读取 v4 子代理树通过。Rust 单次子任务完成能唤醒原包等待，通知在下一模型步投递一次。兼容入口仍由 Node 执行，性能按同机对照记录。[解包验收](../progress/evidence/m0.5/subagent-control-package-proof.json) |
| 10 · 已发布 | `R-60` · 可续跑子代理的消息与中断 | 原包解析目标与映射工具结果，Rust 校验活动调用与直接父子关系并负责续跑、写入和取消。Windows 解包版覆盖两种持久化、活动与空闲送达、继承历史的 fork、官方续跑、中断后重启及跨树拒绝。[发布与证据](../progress/m0.md#m03-r60-子代理消息与中断) |

### R-63 之后的执行顺序

先完成已在接入的后台 `workflow`，验证显式停止、通知、PowerShell 共享作业队列、阻塞子任务的退出回收和原包日志读回。随后根据常用任务的整程耗时、调用频率和进程树内存安排 Rust 迁移。`session-persistence-jsonl`、标准文件与搜索工具、标准 Web、MCP 和图片路径的原生实现纳入基线。Rust 持有 Cordis 插件图、授权、回合和会话写入权。[后台工作流基线](../progress/m0.md#m03-后台工作流基线) · [性能对照](../progress/m0-performance.md) · [运行规格](../spec/0001-runtime-and-compatibility.md)

| 顺序与状态 | 任务 | 产出与验收 |
| --- | --- | --- |
| 0 · done | `M0.5-01` · 冻结 R-66 试用包 | 已发布前台工作流结构化子结果与官方的行为、取消和读回对照。后续以无工具冷启动、第一次原包工具调用、PowerShell 工作区写入、千轮续跑加 32 次短读为基线。[性能报告](../progress/m0-performance.md) |
| 1 · done | `M0.4-04` · `tool-pwsh` 标准前台工作区写入默认选路 | R-67 已发布。解包对照覆盖四次写入、临时根预检、一次性批准、取消、退出回收和同会话切换。锁定原包可显式回退，并继续处理后台 `jobs` 和工作区授权。[R-67 验收](../progress/m0.md#m04-r67-工作区写入默认选路) |
| 2 · done | `M0.3-01`／`M0.5-01` · 前台 PowerShell 首次调用装配 | R-68 在首次获准调用为只读时延后原包写入授权服务装配。纯 PowerShell 和与原包 `read` 同 Worker 的两种场景均已做配对。通过审批后装配、私有临时目录清理和原包回退。[R-68 分段对照](../progress/m0-performance.md#r-68-前台-powershell-只读装配) |
| 3 · done | `M0.3-01` · 后台工作流 | R-69 已对照父模型生成期间的并行推进、结果收集、停止、通知、PowerShell 共享作业列表和挂起子任务的退出回收。解包核对了官方工具声明、父子 v4 日志和带作业授权的前台调用。[R-69 验收](../progress/m0.md#m03-r69-后台工作流) |
| 4 · done | `M0.4-05` · `agent-loop`、`tools`、`tool-executor-native` | 同一 R-69 解包版从千轮历史执行 32 次短读，21 对验证模型请求字节和原包读回。默认 Rust 短读的主要收益来自首次原包调用及内存，后续模型请求间隔的中位数差低于 1 ms。保留既有 v4 提交边界。[分段对照](../progress/m0-performance.md#r-69-千轮续跑的短读后端对照) |
| 5 · done | `M0.4-06` · 常用混合工具链及模型流 | R-70 已交付多个标准 stdio 服务的默认 Rust 选路。两次同包整程 P50 为 965 → 693 ms 和 891 → 705 ms。已通过整组回退、取消、启动失败、进程回收和同会话切换。收尾构建复验 Cordis `llm/stream` 包装与替换。[R-70 验收](../progress/m0.md#m04-r70-双-stdio-默认选路) · [解包复核](../progress/evidence/m0.5/m0-closeout.json) |
| 6 · done | `M0.3-01` · Headless 额外写入目录 | R-71 对照 `--add-dir` 和 profile 字面列表。覆盖 Rust 及原包文件工具、只读、一次性批准、物理路径及进程沙箱。重开须由新运行配置重新授权。[R-71 验收](../progress/m0.md#m03-r71-额外写入目录) |
| 7 · done | `M0.3-01` · 工作流自定义 DeepSeek 子模型 | R-72 验证同模型继承、模型变更时用选中模型的配置、前后台路由、取消和原包 v4 读回。未接入提供方按失败子任务结算。[R-72 验收](../progress/m0.md#m03-r72-工作流子模型) |
| 兼容队列 · planned | `M0.3-01` · 其他模型提供方和 PTC 入口 | 跨提供方的子模型、目前收尾范围之外的 PTC 内嵌工具及持久运行环境继续通过锁定 Node 原包逐项验收。记录授权、恢复和适用配置。[当前收尾](#r-72-后的性能迁移计划) |

候选达到现有配对采样口径，在目标任务的整程 P50 或 P95 有可复测收益，并通过同 profile 的行为、权限、取消和回退验收后，才切换默认实现。完成本批后发布 Windows x64 混合试用包，附隔离比较迁移收益和完整官方 CLI 差距的 P50／P95、峰值内存及进程树数据。真实 DeepSeek 冒烟按 `P-01` 另行验收。[采样口径](#执行顺序) · [P-01](../spec/0001-runtime-and-compatibility.md)

低频设置、账号、插件管理、标题、SQLite 全文检索、连续子代理控制和显式大型编排，优先验证 Node 原包路径。Web 和 MCP 按本地装配与远端等待的占比分别决定。Rust 持有会话、权限和回合调度。清单逐项记录实际执行位置、证据和限制。热点候选按同机复测结果调整顺序，达到行为、回退和端到端收益要求后才切换默认实现。

| 兼容批次 | 条目 | 验收重点 |
| --- | --- | --- |
| Typert 管理宿主 · 已验证 | `typert`、`typert-loader`、`typert-gateway`、`remote-access` | 管理 Worker 的自动发现、注册与卸载、宿主内调用、访问拒绝和流取消与锁定版一致。远程传输随使用入口验证。[宿主内对照](../progress/m0.md#m03-typert-管理宿主) |
| 管理与包清单 · 已验证宿主内能力 | `tool-plugin-manager`、`plugin-package-inventory-deepseek` | R-79 已验收直接安装、升级、卸载和单次批准的模型安装与卸载。包清单已经过宿主内对照，Rust Messages 请求字段仍待验证。[R-79 对照](../progress/evidence/m0.5/r79-plugin-lifecycle-package.json) · [宿主内对照](../progress/m0.md#m03-r55-管理能力) |
| 账号和模型供应商 · 已验证管理宿主及两种主回合 | `authorization`、`credentials`、`deepseek-account`、`llm-deepseek-account`、`llm-pi-ai` | 管理 Worker 对照持久化、脱敏及取消。R-76 接通显式 OpenAI Completions，R-77 接通显式账号路由并验证来源绑定、失效清理、工具回填和双向续跑。浏览器登录、附件和子回合按相应入口验收。[pi-ai 对照](../progress/evidence/m0.5/r76-pi-ai-package.json) · [账号复现](../../tools/m0.5/deepseek-account-cli-interop.mjs) · [管理宿主](../progress/m0.md#m03-r55-账号和模型) |
| 团队和工作流 · 已验证原包宿主及历史接管 | `agent-team`、`tool-agent-team`、`tool-subagent-control`、`ptc-runtime`、`workflow-ptc`、`tool-workflow`、`tool-executor-ptc` | 管理 Worker 中的原包装配、任务板、子代理控制拒绝与等待取消、PTC 内嵌调用和工作流子任务已对照。Rust 可接续原包记录的历史，模型工具派发及跨运行时的审批继续验收。[解包证明](../progress/m0.md#m03-r56-团队与工作流) |

团队任务板收尾后的基线与验收安排。当前候选顺序见上表。

1. **团队任务板已验收。** Node 处理任务规则和工具声明，Rust 负责准入、权限、取消和 v4 提交。Windows 解包版已核对模式开关、越权拒绝、版本冲突、重启续跑和官方读回。[解包对照](../progress/evidence/m0.5/team-headless-package-proof.json)
2. **复测并定位剩余热点。** 先查 R-56 的 Web／MCP 混用尾延迟，再测冷启动、长历史恢复、连续短工具和长上下文模型流。分别记录 Node 首次加载、IPC、工具执行、会话回放与写盘、请求组装和服务等待。已有 Rust 默认路径作为对照，按剩余 Node 开销对完整任务的实际影响排迁移顺序。
3. **只迁有可复测收益的路径。** 优先验证 Web／MCP 混用中仍进入 Node 的配置路径、会话恢复和短工具派发中的重复工作、模型流里的高频适配。每批先用同一版本切换 Rust 与原包做 A/B，再用锁定的官方 Headless 复核。只有在目标任务有稳定整程收益，且权限、取消、P95、历史读回及同会话回退通过后，才切默认实现。若混用尾延迟来自 Rust 路径，直接修复定位到的瓶颈。
4. **验收混合试用版。** 子代理控制、PTC／工作流、低频管理与额外供应商继续按实际入口验收锁定 Node 原包，并记录适用配置。原生流程可独立运行，兼容执行器按需启动。发布 Windows x64 ZIP、兼容清单和性能报告，附冷启动与常驻 P50／P95、峰值内存及混用成本。

<a id="权限收尾后的优先级"></a>

## 已有批次与兼容状态

| 顺序 | 任务 | 完成条件 |
| --- | --- | --- |
| 已收尾 | `M0.3` · `permission` | Windows CLI 字面自定义 preset 已通过原版、发布构建和解包回归。核对默认选择、同配置别名切换、审批覆盖、重启、原版接管、审计顺序和文件结果。动态 `auto` 需要启用原包审核集成，原版默认 Headless 也会拒绝。[验收证据](../progress/evidence/m0.5/custom-permission-package-proof.json) · [动态项实测](../progress/evidence/m0.5/custom-permission-auto-availability.json) |
| 已收尾 | `M0.4-03` · `llm-deepseek` 的标准图片 Files 传输 | 可选 Files 传输已进入 Windows 试用包，验证了上传、重启复用、失效回退及原版双向接管。其他媒体和配额管理按后续性能与兼容验收安排。[发布证据](../progress/m0.md#m04-deepseek-files-上传和可复用文件-id) |
| 已收尾 | `M0.4-01` · `agent-loop` 工具回合落盘 | 根据 Windows I/O 探针和两轮 32 次短读的千轮续跑 A/B，继续使用每批全量同步及现有提交边界。预分配的完整任务收益在交换顺序后未复现。保留原有取消、尾部恢复和官方读回行为。[同步候选和对照结果](../progress/m0.md#m04-工具回合落盘候选收尾) |
| 已收尾 | `M0.4-01` · 前台 PowerShell 的 Windows Job 启动 | `R-28` 已在 Windows 试用包启用。Rust 默认启动 Job，Node 保留原包 `pwsh` 和 ACL。已验收文件边界、一次性审批、超时、取消和同配置原包回退。21 组完整任务 P50 为官方 11,333 ms、DSHR 原包 Job 4,584 ms、DSHR Rust Job 4,082 ms。[解包权限对照](../progress/evidence/m0.5/cli-shell-package-proof.json) · [完整 A/B](../progress/evidence/m0.5/cli-shell-headless-package-ab.json) |
| 已收尾 | `M0.4-03` · 千轮续跑的 WinHTTP 发送方式 | 请求大小分段已取得系统内部时间点。分开发送在两轮诊断构建中缩短千轮任务，但两轮同配置解包版的 P95 均上升，继续用合并发送。保留计时和大请求回归。[分段](../progress/m0.md#m04-messages-请求大小与-winhttp-分段) · [发布构建取舍](../progress/m0.md#m04-大请求候选的发布构建复测) |
| 1 | `M0.4-01` · 高频工具调度 | 32 次原包短读的合并候选两轮完整任务 P95 均上升，沿用现行实现。现行包用默认 Rust `read` 对照官方连续 32 次读取，完整任务 P50 为官方 10,396 ms、DSHR 1,642 ms。优先验收剩余工作流的实际调用频次和装配时间。[候选取舍](../progress/m0.md#m04-原包短文件读取-ipc-候选) · [现行包与官方](../progress/evidence/m0.5/cli-rust-read-chain-headless-ab.json) |
| 已验收 | `M0.3` · 重复工具调用提醒 | `R-32` 由 Rust 在工具结算后跟踪同一回合的重复调用。解包版与锁定原包完成默认、自定义阈值、启停、过滤、失败、续跑及原包文件工具混合模式对照。[告警内容与日志证据](../progress/evidence/m0.5/repeat-tool-reminder-package-proof.json) |
| 已验收 | `M0.3` · 计划模式 | `R-41` 在 Windows CLI 中按需运行 Node 原包的 `plan-mode` 和 `user-questions`。Rust 提交模式与输入并继续回合。已验收锁定版 Headless 双向接续和无答复端的失败行为。[解包对照](../progress/evidence/m0.5/plan-mode-package-proof.json) |
| 已验收 | `M0.3` · 文件观察与版本检查 | `R-43` 已进入试用包。默认 Rust 与原包文本工具组合均通过未读保护、外部改动、重读、连续更新和重启对照。补丁、移动和删除待验收。[解包对照](../progress/evidence/m0.5/fs-observation-package-proof.json) |
| 已验收 | `M0.3` 与 `M0.4` · 大工具文本 | `R-33` 按原包预算保存完整 UTF-8 文本。用锁定版 `web_fetch` 核对头尾、完整字节、双向续跑、越界拒绝和回退，用两种 `grep` 后端验证与搜索预算叠加。同构建开启溢写后，后续模型请求由 94,653 B 减至 2,959 B。[解包对照及基准](../progress/evidence/m0.5/spill-policy-package-proof.json) · [搜索回归](../progress/evidence/m0.5/spill-policy-search-regression.json) |
| 已验收 | `M0.3` 与 `M0.4-01` · 会话检查点 | `R-34` 锁定版与现行试用包在模型回复前分别实时读回 33 次会话日志，检查请求头、步骤和工具结算。Rust 顶层工具在两个日志编码下验证执行前提交，取消及通知失败由已有专项覆盖。[解包对照](../progress/evidence/m0.5/session-checkpoint-policy-package-proof.json) |
| 已验收 | `M0.3` 与 `M0.4-03` · 图像请求预算 | `R-35` 已进入试用包。核对数量、原始及 Base64 字节预算、重复附件、Files 回退、手动压缩和原包双向续跑。同一构建下紧预算将请求体缩小 66.6%。[图像对照](../progress/evidence/m0.5/image-offload-package-ab.json) · [纯文本续跑](../progress/evidence/m0.5/image-offload-text-package-ab.json) |
| 已验收 | `M0.3` · 子代理通知和回合队列 | `R-36` 已进入试用包。用锁定版实测子会话、启动回执和两种完成通知，Rust 的队列领取与失败、取消通过双向续跑。[解包对照](../progress/evidence/m0.5/subagent-inbox-package-ab.json) |
| 已验收 | `M0.3` · 子代理单次启动和管理 | `R-37` 的 Rust 一层 `spawn` 已验证父子会话归属、权限、忙闲通知、Headless 等待和取消。与原版同机对照完整任务和首个子请求。连续消息和更深委托继续使用原版 DSH runner。[解包对照](../progress/evidence/m0.5/subagent-spawn-package-ab.json) |
| 已验收 | `M0.3` · 子代理单次派生 | `R-44` 已进入 Windows 试用包。继承父会话已结束回合，覆盖两种持久化、只读、取消和原版接续父会话。从父模型工具调用到子请求的 P50 为官方 95 ms、Rust 32 ms。持续交流沿用原版。[解包对照](../progress/evidence/m0.5/subagent-fork-package-ab.json) · [真实模型验收](../progress/evidence/m0.5/subagent-fork-live.json) |
| 已验收 | `M0.3` · `agent` 回合位置和原包注册 | `SL-56` 从 Rust 的已提交会话投影定位下一回合和中断恢复。保留 Node 原包 `agents` 服务，已对照其注册、重复与错误身份、停止、异步来源及卸载。[原包注册表](../progress/evidence/m0.5/agent-registry-baseline.json) · [分段基准](../progress/evidence/m0.5/agent-recovery-phase-ab.json) |
| 已验收 | `M0.3` · `commands` 和会话反馈 | `R-38` 验证原包命令注册及独立 `/feedback` 生命周期，Rust 选定的持久化后端原子写入。锁定版和 Rust Headless 会把斜杠作为模型任务。动态命令注册仍由原版运行。[解包证据](../progress/evidence/m0.5/feedback-command-package-proof.json) |
| 已验收 | `M0.3` · 目标状态和人用命令 | `R-39` 用原包执行业务逻辑，Rust 提交并校验目标事件。已验证两种持久化和原包完成、上限阻塞后的日志接管。低频命令按需启动 Node。[解包证据](../progress/evidence/m0.5/goal-command-package-proof.json) |
| 已发布 | `M0.3` · 模型目标工具和后续回合 | `R-40` 进入解包版。已核对 Rust 自动续跑和取消、旧预约与用户续接、锁定原包退出和日志互操作。[Rust 回合](../progress/evidence/m0.5/goal-round-rust-package-proof.json) · [原包用例](../progress/evidence/m0.5/goal-runtime-stock-regression.json) |
| 已收尾 | `M0.4-03` · 大目录会话查询 | 768 个有日志的会话下，两轮都验证八路候选能提高常驻列表吞吐，但两种编码的冷启动列表 P95 均升高，继续用四路。内置投影重放成本低，原包持久缓存通过跨进程读取、Rust 续写和无效检查点回退。[目录样本](../progress/evidence/m0.5/session-catalog-loaded-readers-ab.json) · [缓存对照](../progress/evidence/m0.5/session-projection-cache-cross-process.json) |
| 已收尾 | `M0.3` · PowerShell 后台作业 | `R-29` 已启用。五组官方对照覆盖输出收集、显式停止、退出回收、完成通知和超时转后台，另验收 CLI 取消、独立工具授权及真实 Flash。[解包互操作](../progress/evidence/m0.5/headless-pwsh-jobs-package-proof.json) · [真实模型](../progress/evidence/m0.5/headless-pwsh-jobs-live.json) |
| 已验收 | `M0.3` · MCP 的静态连接、工具和资源 | `R-30` 使用原包支持两种传输。工具定义、文本结果、取消、起连错误、退出回收与精确授权已走解包验收。共用 Node Worker，文件工具加载后移以避免 Windows 启动参数超长。MCP 连接管理、凭据模板、富媒体和热更新继续逐项验收。[原包对照](../progress/evidence/m0.5/mcp-package-proof.json) · [长路径回归](../progress/evidence/m0.5/mcp-long-worker-proof.json) |
| 已验收 | `M0.3` · Web 搜索与抓取 | `R-31` 使用原包处理网络请求。同一回环夹具已对照显式 Direct API、辅助 Messages 搜索、HTTP 文本抓取、运行时授权和取消。原包能读回 Rust 在发出前提交的审计。公网抓取、账号凭据库、代理和设置热更新分别验收。[解包证据](../progress/evidence/m0.5/web-package-proof.json) |
| 并行验收 | `M0.3` · Node 原包兼容 | 低频设置、账号、插件管理和 SQLite 检索可由 Node 按需执行。MCP 和远端插件先测本地装配与外部等待。Rust 持有会话、权限和调度状态。逐项记录实际执行位置、启用条件和兼容证据。 |
| 已验收 | `M0.3` · 会话反馈上报 | `R-46` 按显式配置由同一个命令 Worker 挂载锁定 OTLP 原包。核对全局关闭优先级、上报边界、并行续写、继承历史、收集器拒绝或超时及默认本地记录。[解包对照](../progress/evidence/m0.5/feedback-telemetry-opt-out-package-proof.json) |
| 交付 | `M0.5` · Windows x64 试用及性能报告 | 试用包兼容下一回合队列接管和 Rust 单次子代理委托。分别对照真实启动和既有队列续跑。按场景报告冷启动、连续工具、长会话和附件的 P50/P95、进程树内存、配置差异与复现命令，单列真实 DeepSeek 验收。[版本和证据](../progress/evidence/m0.5/windows-preview.json) · [子代理启动](../progress/evidence/m0.5/subagent-spawn-package-ab.json) · [队列续跑](../progress/evidence/m0.5/subagent-inbox-package-ab.json) · [图像对照](../progress/evidence/m0.5/image-offload-package-ab.json) |

`M0.3` 的后台任务先由 Node 挂载原包 `jobs` 和 `tool-jobs`，复用已授权的 PowerShell 执行器。以一个 CLI 会话为所有权边界，在原包内处理登记、读取游标、停止与销毁。Rust 在相应工具或步骤边界校验并持久化生命周期事件和下一步通知。未收集的完成通知可以推进同一回合。关闭时先记录回合终态，再等待原包回收未退出的任务，在释放日志写者前提交回收结果。增加独立的任务工具授权，逐项对照原包的成功收集、单次输出、完成通知、显式取消和退出清理，并复测纯前台用例。[原版行为基线](../progress/evidence/m0.5/headless-pwsh-jobs-baseline.json)

## 近期已验收工作

1. **Flash 工具历史已收尾（M0.4、M0.5 · `done`）。** 已验收新增工具时的请求前缀、移除或改 schema 后的声明重建、结果回填和原版续写。最终 Windows x64 试用包通过复测，真实 Flash 已调用延迟声明的 `read`。[兼容与性能结果](../progress/m0.md#m04-flash-工具历史) · [打包证据](../progress/evidence/m0.5/windows-preview.json)
2. **连续工具回合的首个派发合批已验收（M0.4、M0.5 · `done`）。** 模型响应和首个派发合为一次耐久提交。8 次工具的持久化追加从 35 次减至 27 次，32 次工具的脚本化完整流程 P50 从 646 ms 降至 469 ms。Zstandard 和 JSONL 截断恢复、通知取消、拒绝及原包读回通过。[合批和性能证据](../progress/m0.md#m04-首个工具派发合批)
3. **交付 `compaction-basic` 的 Windows CLI 主流程（M0.4、M0.5 · `done`）。** 试用包已复验文本与内联图片自动压缩、溢出恢复、换模型前压缩、手动 `/compact` 和官方双向续写。复测触发及未触发压缩的场景。一般文件附件的投影随模型适配器继续验收，独立 `image-offload` 保留在兼容清单。[运行时规格](../spec/0001-runtime-and-compatibility.md#m04-系统提示和目录上下文) · [本批压缩结果](../progress/m0.md#m04-换模型手动压缩和图片压力计量)
4. **迁移 `tool-result-pruner`（M0.4、M0.5 · `done`）。** Windows 试用包已验证重新计量、溢出重试和原版双向续写。Rust 同构建 A/B 的九次请求从 2.34 MB 降至 0.90 MB，任务 P50 从 431 ms 降至 319 ms，计入筛选、裁剪和写盘。另测千轮续跑，现有内置投影恢复 P50 为 0.49 ms，缓存留待更大的会话清单或其他投影场景复测。[裁剪结果](../progress/m0.md#m04-原生工具结果裁剪) · [投影分段](../progress/evidence/m0.5/cli-projection-restore-phases.json)
5. **迁移标准文件技能（M0.3–M0.5 · `done`）。** `skill`、`skill-filesystem` 和 `tool-skill` 的标准 Windows CLI 路径使用 Rust。单次文件技能调用的完整任务 P50 从同构建原包后端的 591 ms 降至 259 ms。目录、权限、原包回退和双向续写逐项核对。其他插件注册的技能提供方继续按各自的兼容条目验收。[原生与原包 A/B](../progress/evidence/m0.5/cli-native-skills-ab.json)
6. **验收 Headless 的脚本入口（M0.3、M0.5 · `done`）。** `dshr headless` 已在相同模型回包下对照原版标准输入、会话接管、推理、工具和 JSON Lines 输出。实际权限 preset、审批交互及子代理树另随对应服务验收。[Headless 兼容规格](../spec/0001-runtime-and-compatibility.md#m03-headless-一次性执行) · [冷启动与行为对照](../progress/evidence/m0.5/cli-headless-stream-ab.json)
7. **迁移常用会话查询并测量大图片开销（M0.3–M0.5 · `done`）。** 标准会话列表、元数据过滤、标题及完整会话的消息表面由 Rust 执行。SQLite 检索继续走原包。大图片续跑的原包装配 P50 为 266 ms。[查询对照](../progress/evidence/m0.5/cli-native-query-ab.json) · [图片分段](../progress/evidence/m0.5/cli-large-image-phases.json)
8. **迁移标准存量图片的请求投影（M0.4、M0.5 · `done`）。** Rust 校验对象路径、长度、摘要、媒体类型和尺寸，复用归一化字节。用同一存量会话对照原包的完整请求和续写。大图片续跑完整任务 P50 从 608 ms 降至 251 ms。转码和缓存变体保留原包。[投影和 A/B](../progress/evidence/m0.5/cli-native-image-projection-ab.json)
9. **收尾自动会话标题（M0.3 · `done`）。** 锁定版 `session-title-llm` 已对照首次有效用户输入、标题写回、失败回退和手动改名优先级。原包由 Node 按需执行，Rust 持有会话和写入权。首个主请求结束时取消未完成的标题，可用显式刷新补生成。[行为与限制](../spec/0001-runtime-and-compatibility.md#m03-会话标题) · [对照证据](../progress/evidence/m0.5/auto-title-interop.json)

## 自动标题之后的实施顺序

| 任务 | 状态 | 范围和完成条件 |
| --- | --- | --- |
| `M0.4-01` 常用工具和回合调度 | `done` | 已复测 1、8 和 32 次短工具调用的冷启动及千轮续跑。首次原包读取主要耗在装配，纯 Rust 连续回合主要耗在持久化同步。常用文件工具和回合调度通过权限、取消、恢复、事件顺序和同 profile 回退对照。[冷启动](../progress/evidence/m0.5/cli-m04-tool-baseline-cold.json) · [解包复核](../progress/evidence/m0.5/m0-closeout.json) |
| `M0.4-02` 首次附加标准图片 | `done` | 标准 PNG、JPEG、WebP 在 Windows CLI 默认由 Rust 完整解码，整批验证后原样发布。四个图片引用的完整任务 P50 从 740 ms 降到 285 ms，验证了对象和请求字节、去重、边界和官方双向续写。试用包已通过真实 Flash 首传和重启读图。转码、缓存变体与特殊配置走原包。[入库 A/B](../progress/evidence/m0.5/cli-native-image-ingest-ab.json) · [试用包用例](../progress/evidence/m0.5/native-image-ingest-package-proof.json) · [真实 Flash](../progress/evidence/m0.5/native-image-ingest-live.json) |
| `M0.4-03` 大历史续跑和模型请求组装 | `done` | 千轮续跑测量历史折叠、请求投影、编码和发送，复验两端输出与日志。内置投影恢复 P50 为 0.49 ms，持久投影缓存由原包承载。[续跑分段](../progress/evidence/m0.5/cli-projection-restore-phases.json) · [收尾复测](../progress/m0-performance.md#m0-收尾构建复测) |
| `M0.3` 原包兼容验收 | `done` | 已对照标准及自定义权限 preset、只读接管、恢复写入和文件工具审批。锁定原包及已知差异按 profile 记录，其他审批分支留在兼容清单。[R-02](../spec/0001-runtime-and-compatibility.md#验收要求) · [逐项清单](m0-native-inventory.md) |
| `M0.5` 混合版试用和性能报告 | `done` | Windows x64 ZIP 包含试用说明。固定回包的同机对照记录整程 P50／P95、进程树和 IPC。真实 DeepSeek 两轮续跑见 R-83 验收。[性能报告](../progress/m0-performance.md#m0-收尾构建复测) · [真实模型](../progress/evidence/m0.5/r83-preview-text-live.json) |

每批用同机、同历史和相同模型回包做两组对照。与官方 Headless 比较完整体验，用同配置的新旧构建或 Rust／Node 后端比较单项收益。预热后交替采样至少 20 对，记录启动到首请求、首个及后续工具结果、完整任务的 P50/P95 和进程树峰值内存。只有目标场景的收益能复测、行为对照和回退均通过时，才切换该路径的默认后端。

`M0.4-01` 的短 `read` 冷启动和千轮续跑已分段。首次派发到返回 P50 为原包 204–249 ms、Rust 3–4 ms，原包样本包含首次启动和激活。复用 Zstandard 编码上下文后，32 次 Rust 读取的累计同步 P50 为新会话 201 ms、千轮续跑 211 ms，编码分别为 9 ms 和 11 ms。Windows 同步候选已按该工作负载完成取舍，下一轮测量仍会启动 Node 的高频工具路径。[冷启动分段](../progress/evidence/m0.5/cli-m04-tool-baseline-cold.json) · [千轮续跑分段](../progress/evidence/m0.5/cli-m04-tool-baseline-resume.json)

`M0.4-03` 的 Files API 已按 R-27 加入试用版，使用 `--image-transport files` 启用。覆盖首次上传、原包双向接管、并发发布、重启复用、失效刷新及内联回退。继续测首次 multipart 装配和外部服务往返，并用多图历史评估缓存读取成本。默认使用内联，配额清理和远端文件管理随模型适配器验收。[原包默认传输](../progress/evidence/m0.5/tool-fs-read-image-stock.json) · [解包对照](../progress/evidence/m0.5/deepseek-files-package-proof.json)

## 已有基线和阶段记录

1. **文件技能保留原包兼容路径。** `tool-skill`、`skill` 和 `skill-filesystem` 先通过原版目录、正文、调用权限、同回合目录变更、双向续写及空目录对照。`--skill-backend dsh` 可继续使用这条路径。[原包对照](../progress/evidence/m0.5/cli-skills-interop.json) · [打包证据](../progress/evidence/m0.5/windows-preview.json)
2. **默认配置的冷启动和千轮续跑已完成分段。** 固定脚本化模型，测标准 Rust 文本读取及分别启用工作区指令、技能、原包目录工具和三者合用。每种模式每个历史负载采集 21 次。原包目录工具首用 P50 为 `379 ms`，同进程第二次为 `4 ms`。其中 Worker 连接和工具组激活分别为 `91 ms` 和 `271 ms`。工作区指令和技能也在首次模型前触发各自的加载。这说明应先优化插件加载及装配，然后重测常驻调度。[当前冷启动样本](../progress/evidence/m0.5/cli-hot-paths-cold.json) · [千轮续跑样本](../progress/evidence/m0.5/cli-hot-paths-resume.json)
3. **工作区指令的常用路径已改用 Rust。** `agent-instructions` 在标准 DSH profile 遇到 `AGENTS.md` 时自动运行。同一构建、工作区及 profile 下，首次模型请求 P50 从原包后端的 `188 ms` 降至原生的 `73 ms`。模型请求及 v4 事件通过对照，保留同 profile 原包回退。下一批按新样本优化剩余 Worker 装配。常驻回合的 `tools`、`tool-executor-native`、`agent-loop`、长会话增量投影和模型流，继续按测得的端到端收益排序。[原生指令对照](../progress/evidence/m0.5/cli-native-workspace-instructions.json) · [共享执行器对照](../progress/evidence/m0.5/mixed-tool-worker-interop.json)
4. **用同一套回归验收混合版。** 标题、设置、插件管理、SQLite 查询和附件规范化继续走 Node 原包兼容路径。Shell、MCP 和远端服务先测本地调度占比。原生默认切换需要通过权限、取消、事件顺序和同 profile 回退。Windows 试用包附两组结果，一组对照锁定版官方 CLI 说明整体体验，一组对照同配置的 Rust 与 Node 路径归因单项收益。101 个配置条目继续跟踪兼容状态。

原包技能和原版文件工具已复用一个按需 Node 进程，各组各自保留 Cordis 上下文和回调授权。千轮混合任务的进程树峰值提交内存 P50 从 95.1 降到 71.2 MiB，完整进程从 1,246 降到 1,118 ms。空历史完整进程 P50 从 1,039 增至 1,073 ms。继续定位原版目录工具首用的装配成本，优先在 Rust 已有目录状态和授权逻辑上减少热路径中的原包装配。[空历史 A/B](../progress/evidence/m0.5/cli-shared-skills-cold.json) · [千轮 A/B](../progress/evidence/m0.5/cli-shared-skills-resume.json)

混合场景的一次分段探针显示，文件工具原包装配约 235 ms，提前导入 `dsh-fs` 和 `dsh-working-directory` 合计约 227 ms。标准 `working_directory` 已切到 Rust，复用原有授权、状态写入和通知。空历史同构建 A/B 中，调用到结果 P50 从 291 降至 3 ms。已验证原包回退、取消、拒绝、工作区边界、重启和目录通知。[装配分段探针](../progress/evidence/m0.5/shared-skills-activation-probe.json) · [目录行为与冷启动 A/B](../progress/evidence/m0.5/native-working-directory-interop.json)

显式 DSH profile 的首个模型请求已从 Rust 生成基础系统头和目录上下文。已核对官方支持段落、persona、工具顺序和双向续跑，既有系统头保留。继续验收 `agent-loop` 的首步装配、动态系统提示和长历史请求组装，优先测模型或工具变化时的请求前缀、重放和首步 P95。[系统提示对照](../progress/evidence/m0.5/cli-native-system-prompt.json) · [会话初始化实现](../../crates/agent-core/src/agent.rs)

`agent-loop` 的长历史请求现按目标模型重放原版的系统更新及压缩摘要。消息索引候选的两次 A/B 均出现完整流程 P95 上升，已撤回。下一批优先对照 `agent-default-model`、每次正常请求的 v4 `request/header` 和 `request/context`，以识别换模型、工具集变化和新请求序列，并验证同一会话的系统提示追加或替换。[消息表面对照](../progress/evidence/m0.5/session-surface-interop.json) · [索引候选复测](../progress/evidence/m0.5/cli-incremental-surface-paced-ab.json)

显式 profile 的默认模型、正常请求边界、换模型通知和工具增删记录已通过原版接续。已覆盖的路径继续运行 Rust，设置编辑及完整 Flash 延迟声明待验收。下一批用已写入的请求边界对照会话存量提示的追加或重排，同时分段测量连续工具调用的本地提交开销。[模型与请求边界原版对照](../progress/evidence/m0.5/request-boundary-interop.json)

已将成功工具步骤尾部和下一步入口合为一次提交。千轮会话中连续 32 次原生工具调用，追加帧数从 163 降到 131，逐次核对逻辑事件及原包读回。动态系统提示继续沿已提交的请求边界验证，后续还要单独测工具结果及模型请求组装。[步骤批次与恢复对照](../progress/evidence/m0.5/step-batching-interop.json)

显式 profile 的系统提示已接入请求边界。Rust 可按模型、persona 或文件工具授权变化更新它生成的节点，导入的原版和旧版系统节点继续保留。[系统提示更新对照](../progress/evidence/m0.5/dynamic-prompt-interop.json)

## 执行顺序

以下为前几轮的执行安排。当前批次优先级见[当前收尾与性能迁移顺序](#当前收尾与性能迁移顺序)。

1. **收尾 `tool-todo` 和交付验证（M0.4、M0.5，已通过）。** 标准 Windows CLI 默认 Rust，验证了同一会话切换原包和无 Node 执行。千轮续跑加一次待办，同配置 A/B 的完整流程 P50 从 `601 ms` 降至 `150 ms`。Windows 试用包包含独立 v4 会话导出、官方续写和切回步骤，解包复测了纯 Rust 与混合流程。[待办回退](../progress/evidence/m0.5/todo-native-interop.json) · [同配置性能对照](../progress/evidence/m0.5/cli-long-resume-native-todo-ab.json) · [续跑互操作](../progress/evidence/m0.5/headless-resume-interop.json) · [打包验证](../progress/evidence/m0.5/windows-preview.json)
2. **优先做启动装配和首次原包工具调用（M0.3、M0.5）。** 官方 Headless 加载和激活 P50 为 `5.36 s`。同一组七个工具原包，Rust 宿主装配到工具可用 P50 为 `296.8 ms`，官方 Loader 为 `438.2 ms`。扩展 Rust 已有的配置解析、依赖排序和按需激活，先覆盖标准 CLI 中实测阻塞启动的原包组。保留原包本身和共享 Node 执行器。分别验收从启动到首次模型请求、首次原包工具结果，以及未用工具时的进程树资源，检查延后加载对首用 P95 的影响。[完整启动分段](../progress/evidence/m0.5/headless-startup-stages.json) · [同包集合对照](../progress/evidence/m0.5/tool-loader-activation.json) · [共用执行器](../progress/evidence/m0.5/mixed-tool-worker-interop.json)
3. **再做常驻回合和工具链（M0.4、M0.5）。** 以 `agent-loop`、`tools` 和 `tool-executor-native` 的契约为边界，测量现有 Rust Core 的流式分发、工具调度、结果提交及热 Node IPC。测试从同一进程连续短回合和每轮多次工具调用开始，优先补齐能减少往返或重复提交的路径。`glob`、`grep`、文本 `read`、`write`、`edit` 和 `working_directory` 在标准配置下已默认 Rust。比较授权、取消、超时、事件顺序和回退。[首工具分段](../progress/evidence/m0.5/long-resume-tool-phases.json) · [工具增量对照](../progress/evidence/m0.5/tool-session-sync.json) · [写入和编辑对照](../progress/evidence/m0.5/fs-mutation-native.json)
4. **按剩余耗时补长会话和模型流（M0.4、M0.5）。** Rust 已负责 `session-persistence-jsonl` 和常用投影。对会话恢复、大目录元数据及 `llm-deepseek` 的长上下文组装和 SSE 分发，按本地 CPU、分配、磁盘和端到端 P95 选择优化。SQLite 全文搜索继续跑已验证的原包，活会话观察和其他投影键继续做兼容验证。[大目录对照](../progress/evidence/m0.5/session-catalog-loaded-readers-ab.json) · [原包全文查询](../progress/evidence/m0.5/session-query-interop.json) · [千轮续跑对照](../progress/evidence/m0.5/cli-long-resume-native-todo-headless.json)
5. **交付 Windows x64 混合 CLI（M0.5）。** 随包说明旧数据副本导入、停止与恢复、后端切换及能力差异。发布相同任务的完整官方 CLI 对照，以及同配置的 Rust 与 Node A/B。附真实模型验收、原始样本和复现命令。[M0 验收](roadmap.md#m0-rust-core-与-dsh-内置后端插件)

后续迁移依据同机剖析重排。启动先看装配、激活和首次原包调用，稳态看回合内重复调度、序列化和长会话恢复。每批用同一份工作负载复测端到端 P95 及主要分段，同时验收原包的行为和数据交换。附件规范化、SQLite 检索等低频路径继续使用已验证的 Node 原包。

共享 Worker 已合并握手和会话依赖加载。长历史采用一次编码，在帧上限内直接发送。千轮原包待办的传输与编码 P50 由 37.3 ms 降为 29.6 ms。下一步分开测首次原包导入与同进程后续工具调用，定位快照投影、原包恢复活会话和回调提交的成本。[依赖合并对照](../progress/evidence/m0.5/cli-todo-dependency-batch.json) · [快照 IPC 对照](../progress/evidence/m0.5/cli-ipc-frame-ab.json)

`agent-instructions` 的首个模型请求及后续工具步骤现在默认使用 Rust 渲染，并保留锁定原包回退。扩大 `agent` 与工具链的行为覆盖时，分别记录空场景和实际启用插件的冷启动。[原生与原包指令对照](../progress/evidence/m0.5/cli-native-workspace-instructions.json)

主要场景复用同机、同输入、同配置和固定模型回包，预热后交替采样至少 20 对，分别记录冷启动及常驻 P50/P95、进程树 CPU 和峰值内存、磁盘及 IPC。候选项通过行为、取消、授权和同 profile 回退验证，并在目标场景有可复测的端到端收益后，切为 Rust 默认。

| 优先测量的场景 | 候选插件 | 判断依据 |
| --- | --- | --- |
| 大会话列表、长历史恢复与连续投影更新 | `session`、`session-projection`、`session-projection-cache` | 定位全量回放和重复投影的 CPU、磁盘与内存占比。测首次恢复及常驻增量更新。 |
| 高频流式回合和短工具调用 | `agent`、`agent-loop`、`tools`、`tool-executor-native` | 测每次调度、事件分发和跨进程往返的累计耗时。权限、审批、事件顺序和取消通过原版对照后切换。 |
| 大目录搜索或文件工具首用 | `tool-fs-search`、`tool-fs` | 同 profile 的 4,096 文件搜索，含溢出写盘的 Rust P50 为 `484.8 ms`，原包兼容路径为 `645.0 ms`。约 11.8 MB 文件常驻读取 P50 从原包兼容路径的 `187 ms` 降到 `31 ms`。`write` 和 `edit` 的原生实现将同配置首次调用 P50 从 `206 / 205 ms` 降到 `10 / 10 ms`，并通过同会话切换回退。[搜索对照](../progress/evidence/m0.5/fs-search-spill.json) · [读取对照](../progress/evidence/m0.5/fs-read-native.json) · [原生与原包首用对照](../progress/evidence/m0.5/fs-mutation-native.json) |
| 模型流解析与长上下文序列化 | `llm-deepseek` | Rust 已有真实调用路径。先用回环响应测请求组装、SSE 解析、分片交付和序列化的本地开销，再决定补全顺序。 |

低频设置、账号、插件管理和标题等能力优先走 Node 原包。Shell、MCP 和远端服务先测本地适配占比，再决定是否替换其调度层。下表保留前一阶段的独立能力评估，列出的迁移范围供性能对照后安排。

| Base 条目 | 候选范围 | 主要困难和通过条件 |
| --- | --- | --- |
| `agent-default-model` | **完整替换，难度低。** Rust 持有默认 `provider`、`model` 与可选 `reasoningEffort`，为新会话提供当前快照。 | `currentSelection()` 是同步调用，混合模式的 Node 适配器应从本地快照同步读取。可用 `configEditor` 时，保存替换完整配置、按提交顺序执行，失败后续保存仍可继续。验证既有会话的显式模型优先、动态更新、同 profile 单一实现和禁用后切回。[锁定源码](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/packages/core/agent-default-model/src/index.ts) |
| `timeout-policy` | **完整替换，难度中。** M0.2 有 Rust 工具执行、取消和包装顺序后，实现按工具声明生效的协作式超时。 | 保留外部取消、本层超时、下游错误的区别。原包在下游执行结束后才返回 `TOOL_TIMEOUT`。验证无超时配置、嵌套包装顺序、取消后清理和重载。JS 工具通过桥接收到可取消请求时，需验证 Node 会把取消传给对应 `AbortSignal`。单次派发由一层超时策略负责。[锁定源码](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/packages/guard/timeout-policy/src/index.ts) |
| `session-title` | **随会话服务完整迁移。** 可先验证本地 fallback、归一化和字节截断，再切换会话绑定。 | 完整插件依赖 `sessions`、`sessionProjections` 和 `agents`，同步 `rename()` 校验活 `Session` 对象身份，同时注册投影、事件和 `llm/stream`。对照中文、多字节字符、空白、过长输入和显式改名。事件发出、优先级、模型生成与取消按原包行为回归。[锁定源码](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/packages/session/session-title/src/index.ts) · [M0.1 生命周期证据](../progress/evidence/m0.1/session-title.json) |
| `storage-json` | **完整替换，难度中高。** Rust 实现 `json` 后端，保留 `storage` 注册和 `storage-domain` 业务语义。 | 同时兼容 `single`、`per-record`、兼容版本读取、同 unit 重复打开拒绝、批量删除、关闭、原子写入和故障诊断。用 Windows 上的旧数据副本对照 Node→Rust→Node 回退，每次只让一个实现写入数据目录。[锁定包文档](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/packages/storage/storage-json/README.md) |

`llm-deepseek` 的 API Key 路径已覆盖流式文本、思考、工具回填、用量、错误、取消、内联图片和可选的 Files 图片传输。思考签名、附件历史和缓存映射均通过锁定版 Headless 双向接管验证。非标准图片可用原包规范化和模型投影。继续验收其他媒体、配额清理和远端文件管理、配置热更新及动态路由。[接入证据](../progress/m0.md#m02-deepseek-messages-接入) · [思考流对照](../progress/evidence/m0.5/cli-thinking-interop.json) · [Files 对照](../progress/evidence/m0.5/deepseek-files-package-proof.json)

## 其他条目的依赖和难度

| 条目 | 评估 |
| --- | --- |
| `working-directory` | Windows CLI 由 Rust 负责授权、目录切换、投影和下一步通知。`tool-working-directory` 默认使用 Rust，定制工具依赖和手动切回使用原包。系统提示装配和访问钩子随兼容验证推进。[行为与回退对照](../progress/evidence/m0.5/native-working-directory-interop.json) |
| `tool-fs-search`、`tool-todo` | 中高。搜索可先移植遍历和匹配，整项替换需验证工具注册、输出上限和同一工作区权限。Todo 与会话投影、状态回放及工具注册一起验收。 |
| `session-persistence-jsonl` | Windows CLI 已完成。Unix 写入权按目标平台另验。新接入的原包按实际事件验证回写。[会话日志规格](../spec/0002-session-log.md) |
| `session`、`session-projection`、`agent`、`agent-loop`、`tools`、`system-prompt` | 高。M0.2 实现 Rust Core 所需的最小合同。全量替换要逐项比较事件顺序、作用域、JS 活对象、可取消流和中间件语义。 |
| `sandbox`、`approval`、`permission`、`tool-pwsh` 和 `tool-bash` | 高。平台进程语义、权限审批及取消清理需要联调。完整迁移等 Windows 与 Unix 对照用例就绪。 |
| `workflow-ptc`、`subagent`、`agent-team`、`compaction-basic`、桌面 Client | 高。依赖跨会话调度、压缩或完整 UI 扩展点，保留原包兼容入口，随依赖能力迁移。 |

## 验收与本机证据

在 Windows x64 及 Node `24.14.0` 上通过锁定 npm 包跑了三个基线用例。`agent-default-model` 的同步读取返回独立快照，缺少配置编辑器时保存保留原配置，卸载移除服务。`timeout-policy` 在 `10 ms` 预算与 `35 ms` 下游执行的用例里，等待下游结束后返回 `TOOL_TIMEOUT`，外部取消与无预算场景透传，并验证原 signal 恢复、卸载后撤销 hook。`storage-json` 两种布局均通过重复打开拒绝、批量删除、兼容版本重开及后端注销。这些是上游原包基线。Rust 替换在实现后跑同一组用例。

原生默认项通过行为对照和切回验证。保留的兼容项沿用原包，Node 保持所需的同步 JS 对象，Rust 通过配置快照、工具调用 ID 或数据句柄交互。可独立走 Rust 的流程按需启动 Node。混合模式的常驻、IPC 和取消耗时计入完整场景。[兼容和回退要求](../spec/0001-runtime-and-compatibility.md)
