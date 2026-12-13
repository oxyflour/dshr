# M1-RT-03 共享宿主审计

当前状态为 done，见 [2026-12-13 装配与恢复验收](#2026-12-13-装配与恢复验收)。下文按时间保留各阶段记录。

2026-12-12 · in-progress · Windows x64 · 审计范围 850eb0c 至 03109e0，以下注明本轮变化。[计划](../plan/roadmap.md#m1-rt-桌面运行时收敛) · [P-0002](../proposal/0002-rust-cordis-runtime.md) · [D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [M0 收尾](m0.md#m0-windows-x64-收尾复核)

## 可复用的边界

[CLI](../../crates/agent-core/src/cli.rs) 先检查 headless profile、安装目录、授权工具与 requires_headless_cordis。需要共享插件时创建 SharedCordis，子任务克隆 Arc，按工作区和会话 ID 建立访问范围。未启用 agent-loop 时另有 drive_cordis 分支。[装配](../../crates/plugin-host/src/profile-runtime.mjs) 读取 profile、overlay 和包解析，调用官方 boot、PluginPackages、Loader 并等待 HMR。退出释放 Fiber。

[Headless 适配](../../crates/plugin-host/src/shared-profile.mjs) 依赖 sessions、agents、tools，按提交游标维护 mirrors，还可交给 Cordis 驱动回合。不能把 name 换成 desktop 直接启动。桌面须在装载前选定允许的插件和 Core 服务，排除官方 Host、Agent、会话及持久化实现。通用部分是 [C-15](../spec/0001-runtime-and-compatibility.md#共享-cordis-宿主验证) 的 [SharedTransport](../../crates/plugin-host/src/shared_transport.rs) 和 [serveShared](../../crates/plugin-host/src/shared-transport.mjs)，按请求 ID 和回调序号配对，单请求取消，关闭时中止在途请求并释放上下文。旧 ToolWorker 与 open_desktop_plugin 使用另一套 Executor 协议，不能直接共用其连接。

## 产品入口

| 调用者与服务所有者 | 触发与释放 | 会话、写入 | M0 对应能力、决定与回归 |
| --- | --- | --- | --- |
| Conversation、react_embedded，Core 与进程内 JS | 空白、历史、内置菜单，组件销毁释放实例 | Core 读写，React 不持有日志 | 保留 RT-02，复验多窗口与迟到帧、installed_core_controls_restore_without_host |
| conversation、stock_turn、delegation_preferences，Core 选工具 | 每回合校验目录、预设、补丁摘要，未命中可走 turn_tool_host | 静态目录只读，Core 写回合 | 改用 profile 解析与实际注册表，验证自定义工具、附件命令、禁用、更新后旧调用被拒 |
| CLI 的 Desktop ToolWorker、模型、技能、团队等适配 | 按工具或提供方连接，释放各自执行器 | 部分依赖 sessions、agents，凭据按提供方传递 | 逐个收敛到 Core 投影，禁止向共享环境扩散凭据。复验无工具发送、父子权限和独立取消 |
| react_input_services、workspace_read、react_presented_files、export_core，Core 授权文件和日志 | 本轮改为首次搜索、文件操作或导出取得同一连接，搜索关闭或请求结束释放，最后一个使用者退出后关闭 | 各目录独立搜索，导出只读传入日志，Rust 发布文件，无会话服务 | 复用 C-15 和一个 Cordis Context。installed_shared_desktop_services 验证跨调用方运行时、目录隔离、ZIP 回调、失败隔离和回收 |
| mcp.rs，Core 绑定授权，插件管理 MCP | 首个实际请求启动，通道关闭释放，旧侧栏另有连接路径 | 工具可有外部副作用，Core 提交结果 | 迁移到共享注册表，分页状态须按请求隔离，复验断连、补丁变化和工具撤销 |
| session_plugins、schedule_worker，插件计时，Core 投递 | 活动任务恢复或操作时启动，无使用者、活动任务和投递后空闲两秒释放。非默认配置或已有旧 Host 时仍走旧链 | 插件写 schedule.json，Core 预留目标并持久化提醒 | C-15 长订阅须独立于工具请求，验证切换时投递、重启去重与唯一调度器 |
| react_input、react_tool_cards、session_cordis、session_plugins，旧会话 Host | selected_session_host 经 ensure_session_host 先连全局，再 attach。切换、分离、关闭按各连接生命周期释放 | prepare_snapshot 导出日志，seedSessions 复制 v4，resolveAgent 创建第二套状态 | 改为只读投影与 Core 命令，验证文件、变更、子会话、终端、PDF、Office、审批和恢复 |
| 设置、插件、自动化、agent_presets、动态工具，旧全局 Host | ensure_desktop_host 或 open_page 经 sidebar_webview、SidebarHost 启动监督脚本，host.mjs fork 官方后端。关闭页面不等于进程退出，宿主关闭时发 shutdown，逾时 kill | 全局可写配置，官方后端拥有会话服务 | 改为受限 Loader 和 Core 服务，复验插件启停、设置重开、异常恢复，再删除监督及回退链 |

独立测试中的 FixtureHost、react_host_parity 和上游页面对照可运行官方进程，只能用于行为比较。产品进程证据须另采集。

## 本轮进程记录

Windows Job 在测试进程挂起时绑定，按完成端口的创建和退出通知记录。单次 installed_shared_desktop_services 启动顺序为测试程序 39280、conhost 35440、DeepSeek Harness.exe 22572（ELECTRON_RUN_AS_NODE）、powershell 18216、conhost 21296、csc 36480、cvtres 38048。后四项来自原包文件关联查询。退出顺序为 38048、36480、18216、21296、22572、39280、35440，Job 归零。此样本只覆盖三个适配入口。原包直接查询同样返回 HRESULT E_FAIL，未验证成功枚举或打开外部应用。

交接记录中的普通发送仍曾启动两个 Node，空白、恢复和菜单仅有测试程序及 conhost。这些历史样本未在本轮重测。尚未取得当前产品全路径进程树，不能据此关闭 D-07。

## 剩余工作估算

按依赖估计剩余 10 个可独立验证的工作单元，规模不等，不折算完成比例。共享装配四项（官方 profile 与受限 Loader、动态目录和更新失效、回合与附件命令、合并 MCP 和定时并验证恢复），会话侧栏三项（文件与变更、子会话和终端、浏览器预览），全局页面两项（设置和动态插件、完整自动化），最后一项删除旧链并加强边界检查。前三组均涉及跨组件行为，工作量较大。之后单独执行 RT-04。

## 2026-12-12 共享装配复验

在 4f27829 的官方 Loader 基础上，MCP 与定时服务共用同一个工具注册表、系统提示、执行器和调用超时策略。注册授权由 Rust 给出，官方 profile 提供实际启用状态和配置。已有定时投递桥随订阅挂载，订阅取消后释放。工具与定时回调均按请求 ID 分流。停用一个调用方不会销毁另一个调用方仍在使用的服务。open_desktop_plugin 入口和两套独立启动脚本已移除。

| 验证 | 实测结果 |
| --- | --- |
| installed_shared_desktop_services | 同一进程加载两组依赖，MCP 目录和定时目录并发返回。重复订阅被拒，释放后仅定时服务与投递桥退出。MCP 仍可查询，最后关闭时回收 Node |
| installed_scoped_schedule、installed_scoped_schedule_delivery | 校验任务归属、子会话拒绝、空闲卸载、重开、已有与新建会话投递。重启只保留一条待处理提醒 |
| installed_mcp_manager_、installed_schedule_、installed_session_export_reads_fresh_logs_without_reopening | 锁定版标准回合、PTC、配置撤销、定时工具与任务删除、导出回归通过 |

Windows Job 完成端口按创建顺序观测到测试程序 33248、conhost 39204、DeepSeek Harness.exe 39464（Node 模式）、powershell 40924、conhost 35328、csc 31688、cvtres 40016。退出顺序为 40016、31688、40924、35328、39464、33248、39204。测试中没有接入外部 MCP 服务器。文件关联查询在此机器上仍返回 COM E_FAIL。锁定版带服务器测试单独运行，不能从这份记录推断其进程总数。

尚未验证在有投递回执时切换旧侧栏或异常退出。现有默认定时工具从锁定的标准预设取注册项，自定义预设及新第三方包的通用授权、热更新与装卸仍需接入。回合的模型、技能等执行器和旧 Host 的路径仍在。余下工作按原清单估算约 9 个单元，其中共享装配还包括自定义 profile 和第三方授权、动态目录及配置、回合与附件命令，另有跨宿主恢复验证。RT-04 另计。

### 2026-12-12 工具卡访问

request_presented_file 和 run_file_request 只访问 Core 已选中的文件或已提交事件。共享运行时的 profile/inspect 按 Core 指定的服务 ID、包名读取官方装配结果，不加载用户模块。默认路径继续使用本地授权。自定义路径在操作期间持有共享引用，最后释放。归档路径、会话、回合和文件句柄检查保留。

首次测试把包名冲突视为替换。锁定版 composeEntries 会跳过冲突补丁，保留原包。修正后直接验证错误包名不能获得注册，同时检查停用后原文件读取失败、恢复后成功、全局补丁撤销应用服务、拦截和非空根入口被拒。后两种配置还需要支持真实的自定义服务，不能计作完整兼容。

installed_native_file_registration_changes 单独运行 1 项通过。Windows Job 复跑退出码 0，依次创建测试程序 28412、conhost 36476、Node 模式的 DeepSeek Harness.exe 25412，按相反顺序退出。测试保持一份共享引用覆盖连续修改，未测独立点击的进程重启次数。两项上游行为对照另行运行，均会启动独立官方测试 Host。

技能目录、输入命令、动态回合、侧栏、全局页面及 Cordis 仍有旧入口。按原审计约余 9 个工作单元，文件卡片只覆盖其中一部分。

### 2026-12-12 桌面工具共享执行

从原执行器提取 scoped-tools.mjs，CLI 与 Desktop 复用同一份处理逻辑。技能、工作区变更、依赖安装、Office 和 Shell 的调用方改为向同一个 DesktopShared 申请独立作用域。部分原包在私有 Cordis Context 注册同名服务，隔离文件访问回调、工具集合、任务所有者和分页状态。每个作用域串行执行，跨作用域可并行。取消时废弃该作用域，其他作用域继续工作。Rust 持有会话和回执。文件工具的 CLI 实现一并提取，未改全部桌面文件工具的路由。

- installed_shared_desktop_services 复用同一进程，验证一个作用域超时退出后另一个仍能收齐大段多字节响应和执行后续请求。Windows Job 记录测试程序 40356、conhost 41200、共享 Node 22716。文件关联查询另有 powershell 15516、conhost 39020、csc 15744、cvtres 41540，全部退出。
- 中间构建曾将普通发送的两个 Node 增至三个。临时调用追踪定位到 Web 和 Team、Shell、技能三组。改为 Shell 和技能共用运行时，删除追踪。最终 installed_core_controls_restore_without_host 使用本地脚本回合，Job 依次创建测试程序 33220、conhost 41300、Node 36600 和 27372，四者均退出。未计入真实联网模型。
- 持久终端后连续跑空闲唤醒两次出现 Aborted，单跑唤醒正常。Job 观察到持久终端测试结束后仍有 Node 存活超过 60 秒，已核对并清理本次测试残留。桌面共享进程现于 IPC 输入关闭、请求和 Cordis 清理完成后显式退出。重跑 installed_minimal_preset_persists_powershell_between_turns，Job 在约 15.17 秒归零，共享进程 40816 在约 15.01 秒退出。此对照包含官方测试进程、Git、终端和 ACL 工具，不代表普通启动。
- Web 的请求审计仍改写全局 fetch，Team 与 PTC 仍使用上游 agents 和 sessions。它们的共享执行器尚待接入 Core 服务。旧 Host 删除仍依赖动态目录、输入、侧栏、全局页面、第三方装配和恢复。约余 8 至 9 个工作单元，RT-04 另计。

### 2026-12-12 按预设查询目录

工具卡移除 run_selected_host_request、selected_session_host 和技能 HTTP 请求。输入框和工具卡共用 input_catalog，按请求向共享运行时查询官方装配结果。使用原包的预设结构校验，按显式预设、空白默认预设、已锁定且无预设三种状态读取注册项。Rust 只接受已知配置和两个锁定包的字面表达式，不求值用户代码。返回前重新读取配置，有变化就丢弃结果。未新增用户可配置字段。

installed_live_preset_catalog 通过官方 insert 补丁新增 custom 并切为默认，验证无预设、指定预设、禁用、缺失和标准预设间的隔离。未创建会话目录或 desktop-subagents.json。连续测试持有共享引用，Windows Job 仅记录测试程序 23236、conhost 38848、Node 41112，均已退出。四个内置预设另行使用独立官方进程对照。

当前查询只覆盖 Core 选定的内置来源。非空根入口、第三方来源和自定义注入尚未接通。自定义命令列表仍可触发输入框连接，不能据单独技能查询推断整个斜杠菜单都已脱离旧 Host。侧栏及 Cordis 等旧入口仍在，剩余约 8 个工作单元，RT-04 另计。

### 2026-12-12 Core 根与输入命令

CLI 和 Desktop 进程内的 Rust Cordis 根改由 agent-core/src/runtime.rs 创建。会话持久化按调用隔离。标题和工具链的六种发布也使用独立服务作用域。plugin-host 的桌面执行层通过参数接收根服务持有的运行资源，移除模块全局 SLOT。只创建根不会启动 JS。锁定原包仍使用 JS Context 和官方 Loader，当前不能宣称所有注册已归入 Rust。没有新增配置入口。

- installed_shared_desktop_services 持有一个 Node 36532，最后一个引用释放后确认回收。系统文件关联枚举不可用，验证了错误隔离。
- installed_input_menu_geometry_uses_the_native_renderer_without_focus 删除对照 Host 后通过。Job 记录测试程序 35200、conhost 12380 和先后出现的 Node 18636、41644，全部退出。浅色和深色各打开一次文件引用与斜杠菜单，不能据此推断普通空白启动也需要 Node。
- installed_core_controls_restore_without_host 脚本回合记录测试程序 28336、conhost 12588、Node 15260 和 36384，均退出。回合组装在模型请求前调用 WebBridge::open。桌面同时启用搜索和 HTTP 抓取，WebSettings::desktop 未选定仅 HTTP 的原生路径，读取工具定义和提示词会连接原执行器。该记录不能证明发起了网页请求。Web 和 Team 共用原执行器，Shell 和技能使用根服务注入的执行层。尚未消除两条执行路径。

后续按服务所有权处理动态回合、JS 注册与卸载、会话侧栏、全局页面、第三方授权与恢复，最后删除监督、镜像和回退。估计还需约 7 至 8 个工作单元，RT-04 另计。

### 2026-12-12 服务依赖与装配

撤回 Web 和 Team 的临时分支。旧执行器依旧存在。桌面共享执行层只携带 profile 解析与官方 Loader，完整 bootProfile 和 cmdline 从其源代码包移出，保留在 Headless 和 CLI 管理命令。Core 声明其持有的服务名，Rust 根据随构建锁定的实现清单计算依赖和扩展，按调用方分配服务。原包实际 inject 和 profile 附加依赖需在该次装配内满足。暖进程里的其他服务不能补齐缺失声明。JS 在加载后检查 Loader 的实际激活状态，最后一个引用关闭时按逆序卸载。

- installed_shared_desktop_services 独立运行通过。仅请求 tools 时实际激活 system-prompt、tools、tool-executor-native 和 timeout-policy。遗漏依赖、空授权、越权注入 sessions 均拒绝。两个所有者依次关闭后 Loader 清单为空。MCP 与调度同时运行后也能全部卸载。Windows 文件关联枚举不可用，验证错误隔离。
- Windows Job 另行运行上述测试，记录测试程序 34696、conhost 41408、Node 42672。Windows 关联程序查询阶段还记录 PowerShell 5476、conhost 42288、csc 40008 和 cvtres 32344。全部退出。独立 GPUI 脚本回合 installed_core_controls_restore_without_host 记录测试程序 35992、conhost 35272 和 Node 17412、31652，全部退出。
- installed_mcp_manager_tools_run_in_the_native_standard_turn 复现同一回合混用两份配置。将独立上游对照目录和产品目录分开，产品内全部服务使用同一路径，重跑通过，保留实际工具结果、失效调用和禁用后工具缺失断言。运行中切换 profile 的拒绝规则不变。

当前清单覆盖工具、MCP、调度及其依赖。未接入的回合执行器、第三方装配、自定义回合目录和旧侧栏仍有独立入口。ensure_desktop_host 可经 sidebar_host.rs 启动 compat/host.mjs 和官方后端。需接通统一服务投影、动态目录和回执，迁移侧栏及全局页面，验证恢复与权限，再删除主机和镜像链。剩余约 7 个工作单元，RT-04 另计。

### 2026-12-12 预设作用域与恢复

锁定版 AgentPresetRegistry.register 会提前装载预设树。桌面使用官方 composeEntries、Preset.Config 和 entryListProblem 获取声明，不调用该注册函数。Rust 服务图显式标记受预设约束的扩展，检查注册标识和所属预设。相同实现和配置可共享装载。配置冲突直接报错，不能让第一个预设替其他预设选择配置。声明校验不能证明整个预设已成功激活。

定时恢复、归档检查和目录查询不再因配置变化创建或重建旧 Host。已打开旧侧栏时仍使用原写入者，目录仍走其 HTTP 接口。撤销后需要重新取得服务，已失效引用不能复活。非空根覆盖和不同配置的同名扩展仍需处理。没有新增用户配置。

- installed_shared_desktop_services 使用 Node 40624，释放后确认退出。验证新增 custom 为默认、显式选择、未授权预设、运行中禁用和恢复文件后的旧引用拒绝。Windows 文件关联枚举不可用，验证错误隔离。
- installed_scoped_schedule_delivery 在 Windows Job 中记录测试程序 17916、conhost 34992。已有会话、标准预设新会话、自定义预设新会话各投递一次，再重启检查去重。Node 19604、19004、38064、5532、28092、37292 逐个运行，前一个退出后才启动下一个。未见监督进程和完整 Host。此记录覆盖调度服务，不含后续模型回合。

完整删除还需约 7 个工作单元，RT-04 另计。conversation.rs 的自定义回合仍经 source.connect、turn_tool_host 和 wait_for_catalog 等待旧 Host 生成 desktop-subagents.json。另有 JS 执行作用域、会话侧栏、全局页面、第三方授权、异常恢复和删除镜像与监督链等工作。

### 2026-12-12 动态回合装配

移除 conversation.rs 的 stock_candidate 分叉和 session_plugins.rs 的 turn_tool_host。回合通过 Core 持有的 DesktopRegistrations 读取当前组合，按锁定的实现元数据查询包的注入声明与配置字段。Core 所有的会话、Agent、持久化等只参与依赖判断，查询不加载这些 JS 实现，也不创建新会话。JS 不执行用户提供的表达式。Rust 从本次有效注册计算依赖，组装原有回合参数。未满足的依赖或循环依赖不能借用暖进程中另一作用域的服务。

- installed_turn_bindings_without_host 逐项比较四个预设的原生文件、技能、Office、Web、Shell、提问、团队、计划、委派与 PTC 等参数。对照数据由独立上游测试核验。额外自定义预设只读、限时提问、缺失依赖、被替换实现和动态表达式用例通过。没有产生 desktop-subagents.json 或 sessions。
- 撤销 MCP 配置后原包拒绝调用，第一次回归发现返回底层错误导致本地错误提示不匹配。增加 Rust 侧 package.json、cordis.yml、cordis.patch.yml 版本检查。原提示和过期调用断言均通过。验证发现版本不符后原引用不再恢复。
- Windows Job 实测 installed_core_controls_restore_without_host 无脚本时仅有测试程序 33188 和 conhost 24460。脚本发送标准回合、执行命令、禁用 user-questions 再发送一轮。两个助手消息均已提交，未生成旧目录和兼容运行目录，窗口没有请求 Host。记录测试程序 4520、conhost 42512、Node 26488、35420、41912，后两个先后运行，峰值两个 Node，全部退出。测试程序的进程树不代替产品全路径验证。

目前覆盖锁定包中已登记的回合实现。非空根覆盖、任意第三方注册和自定义注入尚未验证。随包保留 PTC 子代理接口描述和未改参数的定时工具描述，运行时按有效注册筛选，定时执行前核对实时定义。菜单等仍有旧快照读取。侧栏已启动时，MCP 和定时服务仍能借用已有连接，避免重复启动服务。Web 和 Team 所在旧执行器、会话侧栏和全局页面仍需迁移。另需处理第三方授权、恢复、删除监督和镜像链及端到端复核，剩余约 6 个工作单元，RT-04 另计。

### 2026-12-12 会话投影直读

React 仅在存在订阅时通过当前视图请求字段，GPUI 检查序号及所选作用域，后台读取 InteractiveSessions 的已提交版本。删除嵌入式网络客户端和桌面直接依赖。Client 不接触会话列表、原始事件、Host 地址或 Cookie。每次返回完整的已订阅字段，最后一个订阅释放时取消。当前用 350 毫秒间隔按日志序号检查新版本，未实现无日志变化的激活通知和自定义投影，尚需性能验收。

Windows Job 实测动态主题窗口，测试程序 27280、conhost 39976，第三方插件注册运行仍触发两个 DeepSeek Harness.exe 14960、2556，均退出。无独立 React 子进程。剩余约六个工作单元，包括共享执行与授权、侧栏、全局页面、动态插件生命周期、删除监督和镜像、全路径回归。RT-04 另计。

### 2026-12-12 动态插件直接调用

删除 selected_session_host 和 desktop_host_connection 两个按需创建旧 Host 的入口。动态插件面板、业务卡片的运行、审批、恢复授权版本、停止、移除、主题和调用均经 Rust 持有的共享服务租约。无扩展的空清单不启动执行器。非空清单首次读取时按依赖装配原包，窗口释放后归还租约。未创建另一个会话或写入代理。原有插件的 JS 代码仍在 Core 管理的执行器里运行。

Windows Job 实测主题窗口，测试程序 41496，conhost 34016，DeepSeek Harness.exe 32328。后者命令行含 dshr-node-executor.mjs，无监督器或 dsh-desktop-host 标记，全部退出。上轮同用例是两个 DeepSeek Harness.exe。独立上游对照仍允许旧 Host。本轮没有重测普通回合。

本轮只验证数据目录内由 profile 显式注册的本地文件扩展。摘要用于检测变动，不能证明模块可信。任意来源、扩展增删后的重新装配、进程故障恢复、运行通知回写及其与旧页面同时打开的行为仍需验证。当前仅授予会话标识，原包查找活动 Agent 后注入消息的行为尚未接入。剩余约五至六个工作单元，含共享执行器与扩展授权、侧栏、全局页面、恢复、删除监督与镜像、全路径回归，RT-04 另计。

### 2026-12-12 自动化页与旧启动入口

[M1-RT-03 行为证据](m1.md#m1-rt-03-自动化主页面)。Windows Job 记录测试程序 34808、conhost 33084、原包 Node 执行器 23528，命令行含 dshr-node-executor.mjs，监督器与官方 Host 均为零，全部退出。仅代表冷开任务页。普通回合未重测。

旧路径仍由 session_plugins.rs 的 ensure_desktop_host 经 sidebar_webview.rs 调用 SidebarHost::start，sidebar_host.rs 写出并启动 host.mjs，后者以 dsh-base 和 dsh-web-app 初始化 profile 并 fork 官方 Host。设置、插件管理和会话侧栏可触发此路径，已打开时任务表仍随旧服务。desktop-plugin.mjs 和 executor.mjs 仍创建 JS Cordis Context。Rust 只有一个根不能证明全应用只有一个根。

RT-03 仍有约五组工作。统一 Core 注册与 JS 调用边界，替换全局页面服务连接，替换会话侧栏和镜像，清除任务表交接与旧执行器依赖，删除监督器和 Host 并验证故障恢复及防回归。RT-04 单独验收。

### 2026-12-12 注册由 Rust 决定

[M1-RT-03 验证](m1.md#m1-rt-03-注册生命周期)。Windows Job 下 installed_shared_desktop_services 记录测试程序 2872，conhost 39276，原包 Node 22572，文件关联查询期间另见 PowerShell 32616、conhost 42172、csc 28620、cvtres 2820，全部退出。Node 命令行包含 dshr-node-executor.mjs，未见监督器或官方 Host。本轮没有重测产品冷启动或全路径进程。

锁定版仅解析 Base 得到 99 项，叠加 dsh-web-app 后有 202 项，新增项包含桌面预设、任务、MCP、插件管理和前端。解析这些声明无需启动 webserver。Rust 已接管桌面 profile 注册的租用和释放，JS 仍使用官方 Loader 的 Context 执行原包，其他工具执行链也仍有独立 Context。此项不证明全应用唯一 Cordis。剩余约五组工作与上一条一致，首组仍需替换 JS 根及独立工具上下文。RT-04 未开始。

### 2026-12-12 桌面共享执行器的依赖句柄

[M1-RT-03 回归](m1.md#m1-rt-03-桌面执行器移除-js-根)。Windows Job 测试程序 6788、conhost 13296、Node 41780，文件关联查询另见 PowerShell 4340、conhost 29488、csc 21540、cvtres 42108。Node 命令行含 dshr-node-executor.mjs，未见监督器或官方 Host，全部退出。未测全产品进程。

边界测试遍历 desktop_shared.rs 实际拼接的脚本，禁止构造 Context、RegistryService 与完整 Loader。Rust 根据依赖顺序发布插件句柄，复用须匹配原绑定，原生导入和本地扩展不继承间接授权。JS 仍依赖锁定版内部的 Fiber 和事件结构。未验证任意第三方代码或动态注入延后出现的所有行为。

RT-03 剩余约五组。通用 executor.mjs、model、persistence、session-query 等仍构造 JS Context，Team 等旧执行器另有会话服务。全局页面需要授权的配置和插件清单投影，会话侧栏仍依赖旧页面，任务表仍会交接，随后需删除旧 Host 和监督器并验证恢复。RT-04 单独验收。

### 2026-12-12 后端调用上下文复用

[M1-RT-03 证据](m1.md#m1-rt-03-通用执行器移除-js-根)。Windows Job 实测 installed_core_controls_restore_without_host，不设脚本时仅测试程序 38988、conhost 18252。使用隔离脚本模型执行标准回合、四个本地命令、变更 profile 后的第二回合和恢复时，测试程序 42964、conhost 35216、Node 41676 与先后启动的 35664、32548。三个进程命令行均含 dshr-node-executor.mjs，最多同时两个，监督器和官方 Host 均为零，全部退出。单独测附件暂存时为程序 34132、conhost 42212 和短时 DeepSeek Harness.exe 34936，后者退出过快未采集到完整参数。

plugin-host 源码已无直接构造 JS Context 的调用。profile-boot.mjs 仍由 CLI 管理及 Headless 路径调用完整 boot，通用工具仍有 sessions、agents 服务和临时会话，尚不能证明整个应用只有一套 Cordis 与会话。原生侧栏替换仍需配置与插件清单的授权投影、全局和会话页面迁移、服务与任务表交接清理，以及删除监督器和官方 Host 并验证失败路径。RT-03 剩余约四至五组，RT-04 单独验收。

### 2026-12-12 原包清单只读查询

[M1-RT-03 验证](m1.md#m1-rt-03-原包清单只读查询)。Windows Job 单跑 installed_profile_inventory_without_host，记录测试程序 2212、conhost 34188 和 DeepSeek Harness.exe 26104，命令行含 dshr-node-executor.mjs，三者均退出。未出现监督器和官方 Host。

对照 [Windows 清单](evidence/m1.1/windows-desktop-effective-plugins.json)，24 个包及其行归属一致。202 个 profile 声明的模块、patchId、保护原因一致，session-telemetry-otel 遵循 Core 既有禁用设置。旧 Host 注入的 cordis:include 和两个目录选择器未作为 profile 行返回。空租约未报告活动插件。

清单接口尚未接到产品页面。旧侧栏仍在打开时接管调度器，切换时直接跳过等待会导致两个写入者。剩余约四至五组工作，包括全局页面与配置写入、会话侧栏、回合及调度器所有权、删除主机与镜像、异常恢复和全流程核验。RT-04 另计。

### 2026-12-12 Core 提交插件配置

[M1-RT-03 验证](m1.md#m1-rt-03-core-提交插件配置)。Windows Job 单跑 installed_profile_inventory_without_host，测试程序 41276、conhost 35344、DeepSeek Harness.exe 26168，命令行含 dshr-node-executor.mjs，三者退出。无监督器及官方 Host。测试多次读取和启停时共用执行进程。

原包无 HMR 时返回 restart-required。尚未验证本地安装包在临时目录的解析、热更新和管理页面交互。产品页面仍能启动旧 Host。剩余约四至五组，含全局页面与包管理、会话侧栏、调度与回合所有权、移除监督和镜像、异常恢复与全流程验证。RT-04 另计。

### 2026-12-12 插件管理主面板与随包启停

[M1-RT-03 验证](m1.md#m1-rt-03-插件管理主面板与随包启停)。Windows Job 单跑 installed_plugin_manager_main_slot_without_host，测试程序 18636、conhost 10548、Node 35832（dshr-node-executor.mjs）全部退出。隐藏 GPUI 窗口直接打开进程内主面板，启用并停用自动授权审查，检查磁盘及开关状态，关闭页面。没有监督器、独立 React Worker 或官方 Host。

独立 Client 探针点击查看自动授权审查，发现 useDetailDocumentLabels 尚未实现。包详情、配置表单、安装、更新和卸载及热更新仍待接入，普通插件入口仍走旧 Host。剩余约四至五组，包括全局页面、会话侧栏、调度与回合所有权、删除监督和镜像、恢复及全流程验证。RT-04 另计。

### 2026-12-12 随包详情与文档预览

[M1-RT-03 验证](m1.md#m1-rt-03-随包详情与文档预览)。Windows Job 单跑 installed_plugin_manager_main_slot_without_host，测试程序 41568、conhost 15092、Node 30292（dshr-node-executor.mjs）全部退出。隐藏 GPUI 窗口直接挂载主面板，查看自动授权审查、读取预览、返回并启停，未发现旧 Host、监督器或独立 React Worker。独立锁定原包探针对 16 个随包可选项请求 zh 详情，16 项返回 found，读取 14 张相对路径图片。窗口只验证其中一个包的图片绑定，没有逐项截图比对。

普通入口仍启动旧 Host。下一步需完成包安装及更新、移除、发现、表单和热更新后切换。剩余全局页面、会话侧栏、回合及调度服务所有权、删除监督和镜像及异常恢复共约四至五组。RT-04 另计。

### 2026-12-12 侧栏启动权限收缩

[M1-RT-03 验证](m1.md#m1-rt-03-侧栏启动权限收缩)。测试程序 24580、conhost 35252、四个依次启动并退出的 dshr-node-executor.mjs（42076、42320、14484、30440）。未观察到独立 React Worker、监督器或官方 Host。范围限直接打开的面板、清单、定时和主题测试。普通菜单和会话侧栏仍通过 ensure_desktop_host 启动旧服务。旧 host.mjs 显式 fork 官方程序，和仅解析 dsh-web-app 模板、CLI profile-boot 的整套启动分属不同路径。

剩余全局页面和包管理、会话侧栏、回合及调度所有权、删除旧进程和镜像与恢复入口共约四至五组，RT-04 另计。

### 2026-12-13 工具调用的只读会话投影

[M1-RT-03 回归](m1.md#m1-rt-03-工具调用的只读会话投影)。直接替换会话对象时原版 session-checkpoint-policy 对顶层调用再次 flush，标准 MCP、委派和定时拒绝测试失败。改用 Core 已提交的外层调用后通过。图片回归另发现 MCP Client 读取 requestHeader().config，补入 Core 实际模型路由后通过。对照覆盖标准、PTC、认证 HTTP、子会话权限、图片落盘和重开。尚未验证所有第三方工具钩子对 parent 字段的解释。

Windows Job 独立测 installed_mcp_image_projection_without_host，测试程序 7144，原包执行器 42292，两个先后退出的 node.exe 42668、41468 均为 test-mcp-server.mjs，另有三个 conhost。另测 installed_scoped_schedule 两项，测试程序 7864、conhost 3808，八个执行器依次启动退出，包含空闲后重开、三组投递和重启。均未观察到监督器、官方 Host 或独立 React Worker。

尚有约四至五组工作。全局页面和包管理、会话及文件侧栏、已连接时 MCP 和调度所有权、完整会话快照和旧监督器及恢复入口仍需收敛。另需核查其他执行器的会话和 Agent 生命周期。RT-04 另计。

### 2026-12-13 侧栏子会话投影与重开

[M1-RT-03 专项验证](m1.md#m1-rt-03-侧栏子会话投影与重开)。旧的 seedSessions 在每次挂接时枚举临时日志树，向官方会话存储复制父会话及所有子孙。已删除枚举、批量复制和恢复失败时创建新会话的分支。Rust 使用已校验头对应的相对路径，仅在缺失时向旧存储原子发布选中会话。终端及文件路径仍可能使用该会话的旧 Agent。每条连接仍有供 journal 读取的 host-sessions 快照，完整镜像删除尚未完成。

公开的首次投影读取此前命中旧 Agent 的快照，遗漏旧日志里未写入父目录的子会话。现在与增量读取共用 Core 日志视图。原版 Agent 恢复推迟至确需同步目录或原版服务请求。新增测试验证主会话、一次性与可续接子会话和嵌套历史均能读取，拒绝无关及跨工作区会话，旧可写目录仅有选中会话。测试使用空的额外定时目标目录，没有覆盖投递竞争。

同 ID 重开复现前一次连接已关闭但选择请求被提前放行。按挂接标识核对就绪、取消与关闭后，连续五轮通过。随后将测试中的选择提前到后台挂接之前，且只转发最新挂接请求。Windows Job 单跑 installed_sidebar_keeps_descendants_out_of_writable_sessions，测试程序 21192、conhost 40740、host.mjs 监督器 25020、官方 Host 12452、两个先后运行的 test-client.mjs 18392 和 42932 均退出。该用例经过旧路径，不能作为零 Host 证据。

剩余约四至五组。全局页面及包管理，文件、终端和会话页面，调度及 MCP 所有权，选中会话与日志镜像、监督器及恢复入口删除。RT-04 另计。

### 2026-12-13 移除历史读取镜像

[M1-RT-03 回归](m1.md#m1-rt-03-移除历史读取镜像)。Windows Job 单跑 installed_sidebar_keeps_descendants_out_of_writable_sessions，测试程序 38348、conhost 42140、host.mjs 42336、官方 Host 37336、两个先后运行的 test-client.mjs 33632 和 40532 均退出。选中会话仍写入临时 dsh/sessions，原版终端和文件服务仍可恢复 Agent。旧 Host 仍在，不能作为 D-07 零进程证据。

剩余约四组。全局页面及包管理，文件、终端和会话页面，调度及 MCP 服务所有权，移除选中会话副本和监督器启动及恢复路径。RT-04 另计。

### 2026-12-13 调度所有权

[M1-RT-03 回归](m1.md#m1-rt-03-移除定时任务的-host-转交)。Windows Job 分开运行两个隐藏窗口测试，两次均正常退出。

- installed_schedule_manager_without_host 从菜单分发函数进入，测试程序 26168、conhost 20816、原包执行器 dshr-node-executor.mjs 35636。未观察到监督器、官方 Host、独立 React Worker。
- installed_schedule_manager_retains_owner_across_sidebar_start 先取得任务服务通道，在同一帧打开和关闭设置以触发旧后端，未挂载 CEF。等待后端就绪后通过 GPUI 点击任务并暂停，核对落盘、通道身份及关闭侧栏后通道仍有效。测试程序 42428、conhost 40192、原包执行器 42320、host.mjs 39248、官方 Host 34364。没有第二个原包执行器。此项不能作为全局零 Host 证据。

旧侧栏临时 profile 排除 schedule 和 ui-schedule，未修改用户 profile。独立对照仍保留旧任务网页和投递。此项未覆盖旧设置页面实际渲染、用户在旧插件管理页面热更调度包和第三方替换服务。剩余约四组，包含全局设置及包管理、会话及文件和终端、MCP 的已连接路径、移除选中会话副本及监督和恢复路径。RT-04 另计。

### 2026-12-13 全局页面关闭与 MCP

[M1-RT-03 回归](m1.md#m1-rt-03-全局页面关闭与-mcp)。此前设置或插件页一经打开，隐藏后所有后续回合仍借用旧连接。子会话控制还从会话通道发送请求，而旧侧栏把 MCP 结果送回全局通道。本次删除会话通道传参，由主回合和续接子会话共用同一份连接状态。全局页关闭后清除连接，等待旧进程结束再挂载 Core 的 MCP 服务。前后台回合存续时延后释放，曾连接会话的侧栏仍保留以保护原终端。

Windows Job 单跑 installed_global_close_releases_mcp_before_next_turn，测试程序 22448。在无窗口 GPUI 下使用菜单分发函数打开设置，监督器 9564、官方 Host 17916、stdio 测试服务器 21972。关闭并立即打开插件管理，前一组退出后才出现监督器 10756 和官方 Host 26208，测试服务器 34684 和 30324 先后退出。第二次关闭期间原包执行器 2244 已开始读取注册信息，第二组旧进程退出后才出现 Core 路径的测试服务器 21280 和 5416，二者先后退出。另有原包执行器 9240、dsh-subprocess-local 的 runner.js 41676、两个 git.exe 和 conhost。全部退出。后续脚本模型回合通过真实 stdio 工具计算，Core 日志记录 Fixture sum: 42。未观察到回合重启旧 Host。观察到的两个原包执行器仍需单独核对，不属于单进程验收。

本次未挂载 CEF，未验证真实设置页面的全部交互、热更新和长回合中打开页面的等待时长。旧进程仍由设置、插件管理或会话侧栏触发。尚有约四组，含全局页面与包管理、文件及会话和终端、活动页面的 MCP 连接、删除会话副本与监督及恢复入口。RT-04 另计。

### 2026-12-13 管理器装配归入 Core

[M1-RT-03 回归](m1.md#m1-rt-03-管理器装配归入-core)。旧的清单查询在 desktop-metadata.mjs 单独导入管理器并构造执行环境，绕开 Rust 的注册表。现在原包使用 desktop-services.json 里的声明，和普通服务共用声明检查、依赖绑定、挂载和逆序卸载。仅限 Core 生成的清单操作可以获得 loader 条目快照、profileContext、pluginPackages。普通远程调用不能申请该服务。临时写入副本不跨请求复用，不占用定时投递的订阅通道。插件启用条件按同一组已知表达式在挂载和调用前复核，未知条件拒绝。

Windows Job 单跑 installed_shared_desktop_services，测试进程 26208 和一个原包执行器 14284。测试先在工具服务存续期间并发读取两次清单，拒绝不存在的启停目标后重读，确认原有服务集合不变。定时订阅与 MCP 共存时再次读取并检查工具目录。文件关联枚举还触发 powershell.exe 42236、csc.exe 38628、cvtres.exe 40256，另有两个 conhost。所有进程退出。直接运行时 Windows Shell 关联枚举返回 E_FAIL，此分支仅覆盖失败隔离。没有官方 Host、监督器或独立 React Worker。

Windows Job 单跑 installed_plugin_manager_main_slot_without_host，测试进程 40560、conhost 37288、原包执行器 42008，全部退出。直接打开 GPUI 原版管理器，检查列表、详情图片、返回、包启停和关闭。未经过普通菜单。开发版二进制中同时存在新的 projectLoader 和旧的 dsh-desktop-host 入口。剩余约四组，含全局设置与包生命周期、文件和会话及终端、活动页面 MCP 服务所有权、删除镜像和监督及恢复入口。RT-04 另计。

### 2026-12-13 包来源与版本查询

[M1-RT-03 回归](m1.md#m1-rt-03-包来源与版本查询)。直接打开 GPUI 插件管理主面板，添加插件弹窗通过原版控制器查询注册表。原先只看输入框是否出现时，即便旧客户端产物完全没有发出查询也会通过。现已重建客户端并要求原包返回成功且带 fallbackRegistries。Windows Job 单跑 installed_plugin_manager_main_slot_without_host，测试程序 8688、conhost 36440、共享执行器 31312、读取注册表配置的 pnpm.mjs 26060，均已退出。

单跑 installed_package_queries_without_host，测试程序 36400、共享执行器 5844、pnpm.mjs 共九次（查询配置、检查、取消和版本枚举，最后两次并发）。本地注册表夹具 21224 和三个 tar.exe 仅用于准备对照数据，另有四个 conhost，全部退出。取消检查后挂起的本地 TCP 连接断开，下一次检查返回 1.0.0，清单无修改。手动放入未启用的 1.0.0 测试包元数据，旧快照拒绝查询，新快照列出 3.0.0 和 2.0.0。服务未下载压缩包或运行测试包入口。上述两次均未观察到监督器、完整官方 Host 或独立 React Worker。客户端取消事件与后端断连分开验证，未在真实窗口执行安装。

剩余约四组。包安装、更新、回滚、卸载和市场以及全局设置仍需迁移。文件、会话和终端，活动页面的 MCP 服务所有权，删除会话镜像、监督和恢复路径仍未完成。普通菜单仍启动旧进程。RT-04 另计。

### 2026-12-13 注册表包生命周期

[M1-RT-03 回归](m1.md#m1-rt-03-注册表包生命周期)。Windows Job 单跑 installed_package_lifecycle_without_host，测试进程 42572，原包执行器 42872，注册表夹具 9932，pnpm.mjs 启动 24 次。安装 1.0.0、切换启用状态、升级到 2.0.0、拒绝损坏的 3.0.0 后核对原清单、锁文件与磁盘版本，移除并检查日志。未执行测试包入口。含三个打包用 tar.exe 和四个 conhost，共 34 次启动和退出。

单跑 installed_manager_window_installs_without_host，测试进程 41244，原包执行器 40108，注册表夹具 23596，pnpm.mjs 启动 8 次，另含相同种类和数量的打包工具及控制台，共 18 次启动和退出。GPUI 直接打开管理面板，输入注册表包并回车，原版客户端显示立即启用，磁盘确认仍未启用。两组均未观察到官方 Host、监督器或独立 React Worker。普通菜单仍会经 ensure_desktop_host 启动旧服务。

连续回归曾在取消后切换目录时报告原 profile 仍在使用。把取消移入租约范围，等待卸载后再回执，三项连续回归通过。仅在注册表预检挂起时实测取消。复制 hoisted 安装树有额外开销，拒绝重解析点，多文件提交出错可回滚，尚未证明进程被强制结束时可恢复。

剩余约四组。全局设置和插件管理仍缺 Git、本地来源、构建审批、市场和活动插件热装卸。另需迁移文件、会话及终端，收回活动页面的 MCP 服务所有权，删除镜像、监督及恢复入口。RT-04 另计。

### 2026-12-13 动态插件注册与撤销

[M1-RT-03 回归](m1.md#m1-rt-03-动态插件注册与撤销)。Windows Job 单跑 installed_extension_reselection_without_host，测试进程 41904、conhost 10832、共享执行器 37052。两个独立的视图服务句柄取得同一租约。覆盖同路径替换字节后拒绝调用，停用后旧句柄返回 BrokenPipe，重新启用后加载新代码。另一个消费者全程持有执行器，事件严格依次为 open1 close1 open2 close2。

单跑 installed_local_runner_without_desktop_host，测试进程 39708、conhost 24420、共享执行器 27372。验证原版动态插件的主题、审批、运行和后续版本恢复。两组均全部退出。DeepSeek Harness.exe 用作 Node，入口均为 dshr-node-executor.mjs，无官方 Host、监督器或独立 React Worker。

范围限本地 profile 的 file URL 与 ESM 入口，未验证 CommonJS、传递依赖热替换或运行中第三方包的升级。注册变化在下次获取时检测，未引入文件监听。普通设置、插件管理和会话侧栏仍能经 ensure_desktop_host 进入旧服务。剩余约四组，含全局设置、包管理和普通菜单，文件、会话和终端，活动页面 MCP 服务所有权，移除会话镜像、监督器及恢复入口。RT-04 另计。

### 2026-12-13 插件管理菜单切换

[M1-RT-03 回归](m1.md#m1-rt-03-插件管理菜单切换)。Windows Job 单跑 installed_plugin_manager_main_slot_without_host，测试进程 40696、conhost 22568、原包执行器 1588、查询注册表的 pnpm.mjs 17944。通过隐藏 GPUI 窗口左栏原版插件按钮发送点击事件，检查清单、详情图片、返回、启停和添加弹窗，再次点击同一入口关闭并等待清单释放。单跑 installed_manager_window_installs_without_host，同一路径安装本地注册表的 1.0.0，核对启用提示和未启用的磁盘状态。测试进程 42940、原包执行器 17800、注册表夹具 42656、八次 pnpm.mjs、三个 tar 和四个 conhost。两组共 4 和 18 次进程启动，全部退出，均无官方 Host、监督器或独立 React Worker。

混合路径仍违例。installed_global_close_releases_mcp_before_next_turn 两次从设置切到插件管理，两次设置各启动一组 host.mjs 和官方 Host（34148、40600 及 25536、28336）。切换后旧连接释放，后续 Core 回合的 MCP 结果为 42。含测试进程、两个原包执行器、五次 MCP 夹具、一个工具 runner、两个 Git 和七个 conhost，共 22 次启动和退出。installed_schedule_manager_retains_owner_across_sidebar_start 保持回合存续，从设置切到插件管理再到定时，原调度服务保持。测试进程 42396、conhost 39236、原包执行器 30112、设置触发的 host.mjs 42576 和官方 Host 41324，全部退出。未验证真实设置交互。

剩余约四组。设置和管理页兼容缺口，文件、会话和终端，活动页面 MCP 服务所有权，删除会话镜像、监督器及恢复入口。RT-04 另计。

### 2026-12-13 设置声明与写入

[M1-RT-03 回归](m1.md#m1-rt-03-设置声明与写入)。Windows Job 单跑 installed_settings_projection_without_host，测试进程 43544、conhost 43776、共享执行器 26660，全部退出。空目录读取 21 组设置，无用户清单或补丁写入。拒绝未知命名空间、错误版本、越界字号、非授权字段和表达式。主题字号由 14 改为 18 后验证基础值、显式覆盖和桌面实际偏好。合成搜索密钥写入临时补丁，读回描述及写入回执均不含明文。外部追加注释后旧快照写入被拒，注释保留。

单跑 installed_shared_desktop_services，测试进程 16276、conhost 42416、共享执行器 10756。工具存续期间并发查询两份插件清单以及回合、MCP 和主题声明，执行器 PID 和在用注册集合不变。文件关联查询另触发 powershell 19992、conhost 36720、csc 19968、cvtres 41428。全部退出。两组均无官方 Host、监督器或独立 React Worker。

仍需对接原版设置页，覆盖字段重置、嵌套编辑、凭据、模型和运行中服务刷新。未以声明读取证明插件已激活。仅测试声明投影和已有动态主题接口。剩余约四组，包含设置及管理页兼容缺口，文件、会话和终端，活动页面 MCP 所有权，删除镜像、监督器和恢复入口。RT-04 另计。

### 2026-12-13 设置弹窗与表单

[M1-RT-03 回归](m1.md#m1-rt-03-设置弹窗与表单)。Windows Job 单跑 installed_settings_window_without_host，测试进程 37416、conhost 43492，打开和重开设置先后记录执行器 41816、42016，均加载 dshr-node-executor.mjs，全部退出。官方 Host、监督器、独立 React Worker 均为零。

仅覆盖直达面板的 React 事件与持久化。普通设置按钮和会话侧栏仍会经 ensure_desktop_host 启动旧链路。剩余四组包括设置与管理页功能补齐、文件和会话及终端、活动页面 MCP 所有权、镜像与监督及恢复入口删除。RT-04 另计。

### 2026-12-13 删除侧栏磁盘会话镜像

[M1-RT-03 回归](m1.md#m1-rt-03-删除侧栏磁盘会话镜像)。Windows Job 单跑 installed_sidebar_keeps_all_history_out_of_writable_sessions。连续两次挂载同一父会话，核对列表仅有当前会话、子树和跨工作区隔离、文件列表及嵌套目录中的 ConPTY 创建、输入输出、关闭和终端控制器重载。两次均无 dsh/sessions 目录。测试进程 43256、conhost 41232，打开侧栏仍启动监督进程 43764 和官方 Host 42212。另有四个 test-client.mjs 测试调用，手动终端两次分别启动 OpenConsole 与 cmd。全部退出，无独立 React Worker。

产品仍向旧 Host 发送内存历史帧，独立对照保留临时磁盘镜像。剩余四组为设置与管理页、会话和文件及终端脱离旧 Host、活动页面 MCP 所有权、拆除进程与内存历史转发及恢复路径。RT-04 另计。

### 2026-12-13 移除旧 Host 模式目录写入

[M1-RT-03 回归](m1.md#m1-rt-03-移除旧 Host 模式目录写入)。Windows Job 单跑 installed_preset_declarations_ignore_legacy_grants，仅测试进程 41884 和 conhost 9788。在旧目录文件损坏时核对模式、顺序、命令和自定义默认值，确认旧文件原样保留。单跑 installed_turn_bindings_without_host，测试进程 41000、conhost 43364 和共享执行器 26104。两次官方 Host、监督器和独立 React Worker 均为零。

侧栏专项仍有测试进程 8520、conhost 40028、监督器 30328、官方 Host 3000、四次 test-client.mjs 以及两次真实终端请求各触发的 OpenConsole 和 cmd。全部退出。连续两次切换会话未生成授权快照或磁盘会话镜像。开发构建搜索仍可见 dsh-desktop-host，未见 desktop-subagents.json、comparison-catalog.mjs 或 mountDelegation。此处只验证锁定清单和本地补丁，未验证任意扩展包提供的模式。仍有四组工作，包括设置及管理页、会话与文件及终端、活动页面 MCP 管理权、移除监督进程和内存历史转发与恢复路径。RT-04 另计。

### 2026-12-13 删除无会话的兼容挂载

[M1-RT-03 回归](m1.md#m1-rt-03-删除无会话的兼容挂载)。Windows Job 单跑 installed_session_close_releases_host_before_next_turn。测试进程 39348，首次侧栏监督进程 40216 与官方 Host 36156，退出后重开为 17944 与 41576。两次均请求实际 MCP 目录，折叠保留连接，切到新会话后均退出。后续回合调用 fixture 得到 42。全程另记录四次 dshr-node-executor.mjs、六次测试 MCP 服务、一次 subprocess-local runner、两次 git 及 conhost。进程均已退出，独立 React Worker 零个。此用例为无头 GPUI，未测产品窗口冷启动。

普通设置按钮和会话侧栏仍启动旧链路，仍需完成设置与管理页、会话及文件和终端、活动页面 MCP 所有权、删除旧监督与 Host 及历史帧和恢复路径四组工作。RT-04 另计。

### 2026-12-13 Core 设置路径编辑与分区版本

[M1-RT-03 回归](m1.md#m1-rt-03-Core 设置路径编辑与分区版本)。Windows Job 单跑 installed_settings_mutations_without_host，测试进程 38864、conhost 43516 和 dshr-node-executor.mjs 31180 全部退出。官方 Host、监督器、独立 React Worker 和 MCP 测试服务器均为零。测试以禁用的服务器定义检查配置，不执行其命令。核对了权限重置、分区版本、MCP 服务增删、无效传输、数组删除和追加、外部编辑冲突。独立上游对照运行原版权限重置与重开。

编辑只处理已授权声明，同一分区有多条 config 覆盖时拒绝写入。普通设置按钮和会话侧栏仍启动旧链路。剩余四组为设置与管理页、会话及文件和终端、活动页面 MCP 所有权、删除监督器与 Host 及历史帧和恢复路径。RT-04 另计。

### 2026-12-13 进程内设置分区和插件清单

[M1-RT-03 回归](m1.md#m1-rt-03-进程内设置分区和插件清单)。Windows Job 跟踪 installed_settings_window_without_host，测试程序 40580、conhost 41228。两次打开设置分别按需启动 Node 执行器 35756 和 38764，前一个退出后再启动下一个，均为 DeepSeek Harness.exe 执行 dshr-node-executor.mjs。监督进程、完整 Host、独立 React Worker 均为零。测试直接进入进程内设置页。普通设置按钮和会话侧栏仍通过 session_plugins.rs 启动 host.mjs 和完整 Host，尚未通过 D-07。

### 2026-12-13 管理页复用 Core 配置表单

[M1-RT-03 回归](m1.md#m1-rt-03-管理页复用 Core 配置表单)。Windows Job 跟踪 installed_plugin_manager_main_slot_without_host，隐藏 GPUI 窗口从侧栏打开插件管理页。测试程序 43900、conhost 23824、共享 Node 执行器 34592，查询包源另启动 pnpm.mjs 26000。全部退出。未见完整 Host、监督进程、独立 React Worker 或终端进程。核对的是配置保存和读取，未覆盖真实回合并发上限和实际终端超时。普通设置、会话侧栏仍走旧链路，管理页其他配置和热更新未完成。

### 2026-12-13 变更审阅与停靠文件预览

[M1-RT-03 回归](m1.md#m1-rt-03-变更审阅与停靠文件预览)。Windows Job 跟踪 installed_changes_review_without_host。隐藏 GPUI 测试进程 42448，脚本回合和管理页共出现两个 dshr-node-executor.mjs 执行器 30796、38896，原包 runner.js 40080，git 2、PowerShell 2、csc 2、cvtres 2、conhost 4。全部退出。完整 Host、监督程序、独立 React Worker 均为零。验证历史审阅、文件读取、中文及 # 路径、指定行、管理页往返和切换会话。显示文件位置仅验证请求，未实际启动外部应用。后台标签恢复文件和行号，未验证缩放和滚动位置。普通设置、会话文件树、终端、子代理及 PDF 和 Office 预览仍依赖旧链路。

### 2026-12-13 管理页跟随 Core 配置变更

[M1-RT-03 回归](m1.md#m1-rt-03-管理页跟随 Core 配置变更)。Windows Job 跟踪 installed_plugin_manager_main_slot_without_host，测试进程 43852、conhost 43720、共享 Node 执行器 18284，包源查询期间 pnpm.mjs 24128，全部退出。配置卡在页面内撤销和恢复，未见旧 Host、监督进程、独立 React Worker。仅验证页面清单和配置卡变更，未验证执行中插件的热装卸。普通设置、会话侧栏仍可启动旧 Host。

### 2026-12-13 活动页面的 MCP 归属

[M1-RT-03 回归](m1.md#m1-rt-03-活动页面的 MCP 归属)。Windows Job 跟踪 installed_global_close_releases_mcp_before_next_turn，测试进程 24016。两次打开普通设置各启动一组旧监督程序与完整 Host，40028 和 17088 退出后才启动 40140 和 7632。调度及共享服务执行器 35768，三次脚本回合另有执行器 42472、44868、37468，本地 runner.js 3 次，git 6 次，conhost 10 次。独立 React Worker 为零。仅打开页面未启动测试 MCP。每回合锁定客户端先启动一次 server/discover，测试服务拒绝后退出，再启动一次完成 initialize 和 tools/call，共 6 次，三个回合均从已提交日志验证 42。全部进程退出。开发二进制未检出旧 MCP 请求、取消、结果和调度活动消息，仍包含 dsh-desktop-host。普通设置、会话侧栏仍依赖旧 Host，未验证第三方自定义服务对旧页面的依赖。

### 2026-12-13 兼容模型复用 Core 执行器

[M1-RT-03 回归](m1.md#m1-rt-03-兼容模型复用 Core 执行器)。Windows Job 跟踪 installed_shared_model_scopes_without_host，测试进程 37880、conhost 2572、共享执行器 45040，全部退出。模型目录、两个模型及插件清单共用一个 dshr-node-executor.mjs，独立模型进程、监督程序、旧 Host、React Worker 均为零。最初共用一个地址时取消后收到空连接，改用两个独立回环地址并验证取消后首个连接关闭。两个模型使用同名不同值的合成凭据，另一个完成流式回复，关闭后清单仍可读取。未测在线账号。普通设置按钮和会话侧栏仍依赖旧 Host。

### 2026-12-13 Core 按服务名绑定依赖

[M1-RT-03 回归](m1.md#m1-rt-03-Core 按服务名绑定依赖)。Windows Job 跟踪扩展重选测试进程 31748、conhost 22644 和按需启动的 DeepSeek Harness.exe 42792。后者以 Node 执行 dshr-node-executor.mjs，两个本地扩展可同时注册同名私有服务。全部退出，无监督进程、官方 Host 或独立 React Worker。共享服务另测 PID 27048 已回收。此处验证依赖注入边界，不提供进程内不可信代码沙箱。普通设置按钮与会话侧栏仍可走旧 Host。

### 2026-12-13 按导出名装配设置控制器

[M1-RT-03 回归](m1.md#m1-rt-03-按导出名装配设置控制器)。Windows Job 跟踪 installed_settings_window_without_host 测试程序 25752、conhost 8672。两次进入进程内设置页，按需启动的 DeepSeek Harness.exe 42472 与 43324 顺序执行 dshr-node-executor.mjs，前者退出后才启动后者，全部回收。无官方 Host、监督进程或 React Worker。验证新配置直接显示的遮罩输入框和模型编辑入口。另用临时目录验证合成凭据写入、读取配置状态、删除、拒绝无关引用和过期配置。未进行真实外部模型发现或账号登录，普通设置入口和会话侧栏仍启动旧 Host。

### 2026-12-13 共享服务订阅与账号授权回调

[M1-RT-03 回归](m1.md#m1-rt-03-共享服务订阅与账号授权回调)。Windows Job 中 installed_account_flow_without_host 测试程序 43972、conhost 40660，读取设置触发 DeepSeek Harness.exe 27548 以 Node 执行 dshr-node-executor.mjs。全部退出，无官方 Host、监督进程或 React Worker。临时目录和本机模拟平台验证错误 state 拒绝、取消再登录、授权码交换、状态通知不含令牌、退出及回调关闭。共享服务专项另测单次与流式调用不能互换，取消订阅不影响后续请求，PID 43512 已回收。未使用真实账号，未覆盖浏览器交互。账号 Client 尚未接入进程内面板，普通设置按钮和会话侧栏仍会启动旧 Host。

### 2026-12-13 普通设置入口移出旧宿主

[M1-RT-03 回归](m1.md#m1-rt-03-普通设置入口移出旧宿主)。Windows Job 跟踪 installed_settings_window_without_host 测试程序 43108、conhost 41936。两次进入普通设置触发 DeepSeek Harness.exe 43480、26208 先后执行 dshr-node-executor.mjs，全部退出。未见监督进程、官方 Host 或独立 React Worker。账号回归使用本地模拟授权，未登录真实账号。外观、快捷键等通用设置贡献尚未全部覆盖。会话侧栏仍经 show_session_panel、ensure_session_host、SidebarHost::start 到 compat/host.mjs 显式 fork 官方服务，须解除会话绑定并验证恢复和回退。

### 2026-12-13 子会话直接订阅 Rust 回合

[M1-RT-03 回归](m1.md#m1-rt-03-子会话直接订阅 Rust 回合)。Windows Job 跟踪只读与增量切换测试程序 20684 和 conhost 32112。加入脚本模型续聊、排队和中断后，测试程序 43128、conhost 31972，子回合按需拉起 DeepSeek Harness.exe 43392 执行 dshr-node-executor.mjs，全部退出。两次未见官方 Host、监督进程或独立 React Worker。验证拒绝其他根的子节点、错误父关系与根自身。面板的复杂工具卡、附件交互和原版多窗格布局仍需验证。右栏通用入口、会话插件页与 PDF/Office 预览仍可进入 show_session_panel，包括恢复路径。

### 2026-12-13 PDF 预览脱离旧宿主

[M1-RT-03 回归](m1.md#m1-rt-03-PDF 预览脱离旧宿主)。Windows Job 单独跟踪已存会话的文本与双页 PDF 打开、翻页、管理页覆盖及切换会话。仅测试程序 2616 和 conhost 41592，均退出。另测含写文件回合的审阅流程，测试程序 44476、两个 Node 执行器 41160 和 42148、dsh-subprocess-local runner 35588、Git、PowerShell、csc、cvtres 与控制台进程退出。两次未见官方 Host、监督进程或独立 React Worker。PDF 为单页位图显示，不含文本层、密码输入或批注。Office、通用右栏、会话插件页和相关恢复仍依赖旧 Host。

### 2026-12-13 文件预览退出旧侧栏

[M1-RT-03 回归](m1.md#m1-rt-03-文件预览退出旧侧栏)。Windows Job 单跑 `installed_office_pages_without_host` 记录测试程序 41032、样本生成 Python 8412、控制台及两次顺序执行的 Node 34204、42748，分别在 Word、PowerPoint 转换时调用 dsoffice 40932、15168。全部退出，无官方 Host、监督进程或 React Worker。表格验证 XLSX 工作表切换、单元格和公式，未验证旧 XLS，未覆盖复杂图表及全部格式。产品通用右栏、会话插件页及恢复仍可经 `ensure_session_host` 启动旧 Host。`compat/host.mjs` 显式初始化 dsh-base 和 dsh-web-app 并 fork dsh-desktop-host，后续须从产品移除整条启动链。

### 2026-12-13 产品移除旧宿主

[M1-RT-03 回归](m1.md#m1-rt-03-产品移除旧宿主)。Windows Job 从创建到退出记录新进程。产品 target/debug/dshr.exe SHA256 `C88260EFB1E3C5FD74EF3A48997D5D0678E8F4B43A1F93CF2AB7D30BD6C8779D`，三次独立空白目录无参数运行均仅有自身，退出码 0。脚本同时扫描二进制旧启动与连接标记。

| PID | 窗口响应 ms | 峰值工作集 B |
| --- | ---: | ---: |
| 8912 | 844 | 151584768 |
| 43864 | 813 | 151740416 |
| 40380 | 813 | 151158784 |

窗口响应中位数 813 ms。输入框就绪与完整交互性能需另测。以下为不同批次的测试程序，PID 可复用。

- `installed_workspace_panel_without_host` 测试 41828 和 conhost 39248。读取预设启动 44148 并退出，终端服务启动 41508。两者均为 DeepSeek Harness.exe 执行 dshr-node-executor.mjs。手动新建 cmd 触发 OpenConsole 42600 和 cmd 38908。切换未另开终端，全部回收。
- `installed_core_controls_restore_without_host` 43272 和 conhost 44700。七类内置界面 `embedded_ui_` 8912 和 conhost 45032。均无独立 React Worker。
- `installed_session_close_releases_host_before_next_turn` 沿用原测试名，验证真实预设和自定义 MCP profile 的三回合。测试 43644，累计 4 次 Node 执行器、6 次 stdio 测试 MCP、3 次 subprocess-local runner、6 次 git、10 次控制台，全部退出。以上无旧宿主或监督进程。

剩余两组验证。RT-03 继续对照全局检索、终端富文本与滚动历史、输入法、会话插件交互、外部网页和动态卸载恢复，检查多执行器重叠。RT-04 补全多窗口、异常恢复及同负载性能。未将旧宿主对照或缺失功能计入通过。

### 2026-12-13 共用回合执行器与 QuickJS 兼容性

[M1-RT-03 回归](m1.md#m1-rt-03-共用回合执行器与-quickjs-兼容性)。Windows Job 逐次观察，脚本模型用于控制回合内容。测试程序和产品分开记录。

- `cargo build --locked -p dshr-desktop --bin dshr`，`python tools/m1.4/verify-desktop-process.py`。产品 SHA256 `20EB560AEB6E85FE0365998961D069AB185ADC7E08A305CBCA9D87E35E5E47B9`。仅 dshr.exe 35036，窗口响应 875 ms，峰值工作集 151769088 B，退出 0。单次数据不代表性能趋势。
- 标准无工具回合测试 11288、conhost 37964、原包执行器 35492。读取预设与工具准备共用执行器。测试完成全部退出。
- 会话页和 MCP 三回合测试 34984，原包执行器 30584，较上批同用例累计 4 次降至 1 次。另有 6 次 stdio 测试服务、3 次 dsh-subprocess-local runner.js、6 次 git、10 次控制台。全部退出。以上样本中旧 Host、监督程序及独立 React Worker 均为零。
- Rust 根管理 profile 服务选择与租约。JS callFrame 仍执行局部依赖查找、Fiber、事件和释放。CLI 的 execute_profile_admin 路径仍为经 Rust 批准的 plugin_manager 调用手工提供工具和策略上下文。该路径与桌面服务装配分开，后续替换需验证批准、拒绝、撤销、profile 变更和越权调用。凭据及依赖进程环境的执行器未强行合并。
- 修复前嵌入层会丢弃 DataView 内容并将跨块字节解成替换字符。修复后包含 BOM、中文与表情的 13 字节样本在全部 14 个切分位置与 Node 一致，另验截断、重用与错误。TextDecoder 限 UTF-8 及其别名，其他编码抛 RangeError。Intl、DOM、定时器和 Node API 仅覆盖内置组件所需子集。新版本客户端仍需逐项对照，第三方后端包不迁入 QuickJS。

### 2026-12-13 装配与恢复验收

[M1-RT-03](../plan/roadmap.md#m1-rt-桌面运行时收敛) · [S-0001 D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [逐项结果与进程记录](evidence/m1.4/rt03-acceptance.json)。以下结论更新本页先前的迁移状态。锁定 dsh-v0.2.2-rc.5，9c2670d3bce5275e0d1610272958121af87787bb，Windows x64 build 3f85d888b1297107937d9bd5b853f7e733e179a4。

| 完成条件 | 代码和所有权 | 验收证据 |
| --- | --- | --- |
| Core 统一注册和授权 | [根服务](../../crates/agent-core/src/runtime.rs) 提供 PluginRuntime。Graph 决定实现，Leases 校验包、依赖、导出名与租约。JS 保留原包所需的局部 Fiber、事件、私有子插件及清理函数。 | desktop_graph、desktop_leases 单元测试拒绝缺失、循环、重复和跨租约借用。installed_shared_desktop_services 核对同时使用多个调用方时的 PID、取消和最后释放。 |
| 自定义配置与动态回合 | TurnCatalog 在工作区与预设范围内选取实际声明。内置静态描述只用于未修改发行包的只读展示和对照。工具与 TeamBoard 共用 Core 提供的传输，回调队列彼此独立。 | installed_turn_bindings_without_host 对照预设和自定义只读工具，另验旧授权失效、附件暂存、斜杠菜单、图像消息和无工具回合。 |
| 侧栏与会话 | GPUI 工作区、子会话、变更、文档、Office 和手动终端使用 Core 选中的会话。终端控制器只有显式操作可用，原会话句柄不跟随切换。 | installed_workspace_panel_without_host 覆盖 A → B → A、输出与关闭。installed_session_remote_without_host 拒绝跨会话操作。另验子会话、审阅、PDF 和 Office。 |
| 设置、管理、自动化 | 管理页使用私有 Loader 投影。设置按版本写入。调度器借用 Core 的服务，Core 校验目标、提交提醒和持久化回执。 | 窗口操作、配置变更、安装和取消、任务详情编辑、侧栏切换、子会话拒绝及重启单次投递。已安装插件对照使用临时目录，未操作真实账号。 |
| 动态 Cordis | 本地文件授权绑定路径、内容摘要和所需服务。插件只得到批准的导入。旧版不能接管新实例。 | installed_local_runner_without_desktop_host 与独立上游测试共用行为用例，覆盖拒绝、批准、恢复、停止和移除。主窗口主题更新期间保留活动卡片。installed_extension_reselection_without_host 验证多消费者、换版与卸载。 |
| CLI 调用与跨语言注入 | [R-78 派发](../../crates/agent-core/src/plugin_manager_cli.rs) 消费单次批准。Rust 选择原包 systemPrompt 和 tools。管理方法保留原服务接收者，策略快照由原包按批准模式计算。JS 不再手工调用原插件 apply、伪造工具注册表或写死完全访问模式。 | 锁定 CLI 改动前后分别运行 plugin-manager-headless.mjs。比较分页、审批路径、允许一次、下一次拒绝、取消、配置重开与 v4 回读。另验普通管理请求伪造批准失败。 |
| 故障与资源释放 | 通道出错即唤醒回收任务。新请求等待旧进程退出，旧请求不转发。活动定时订阅仅在已就绪的执行器断开后尝试一次恢复。 | installed_extension_recovers_after_executor_exit 保留另一消费者并触发退出。原调度通道再次成功列任务，代码替换被拒，恢复原字节后重新选取，旧句柄返回 BrokenPipe，禁用后观察到释放。 |
| 旧入口与回退 | 产品无 Host 启动、附加、监督、会话镜像和独立 React Worker。上游旧宿主限测试编译。CEF 限用户主动打开的外部内容。 | runtime-boundary.test.mjs、产品二进制双编码标记检查和 Windows Job 记录。独立上游夹具未计入产品进程验收。 |

**进程与隔离**

- 无参数交付构建只有 dshr.exe 22992，窗口响应 859 ms，峰值工作集 151703552 B，退出码 0。仅为单次进程验收。输入框就绪和同机负载比较留给 RT-04。
- 故障测试的执行器 PID 依次为 11856、32548、28640、44072，每次均先退出再创建。分别经历故障、订阅恢复、重选与禁用。应用层不要求所有 Node 负载强制单进程。对照测试控制台的 conhost 不属于普通启动。
- CLI 原包管理使用单次进程隔离写事务及 profile 环境。批准执行后关闭。拒绝、取消和静默回合启动管理进程数均为零。桌面凭据读取隔离环境变量，原包附件处理按存储及提供方隔离，搜索按应用查询对象隔离内存 SQLite，语法高亮及公式在首次请求后由应用队列复用。对应对象关闭、出错重建或应用退出时释放。外部命令、MCP、手动终端和外部网页仍按实际动作运行。
- QuickJS 仍限内置界面。七类 Client 的窗口隔离、迟到消息、定时器、超时和 UTF-8 切分用例通过。后端原包保留 Node 环境。完整浏览器 API、任意编码和任意第三方 UI 不在本轮兼容结论内。

**复验**

1. `cargo test --locked -p dshr-agent-core -p dshr-plugin-host --lib`、`cargo test --locked -p dshr-desktop --bin dshr`。按 JSON 中的 installedTests 分组将测试全名作为过滤器追加到对应测试命令的 `-- --ignored --test-threads=1` 后。使用锁定安装目录和隔离临时目录。
2. 指向本机 Chrome 后运行 `node --test --test-concurrency=1 crates/desktop/compat/runtime-boundary.test.mjs crates/desktop/compat/sidebar-client.test.mjs crates/desktop/compat/react-cordis.test.mjs crates/desktop/compat/react-tool-cards.test.mjs`。
3. `cargo build --locked -p dshr-desktop --bin dshr`，随后 `python tools/m1.4/verify-desktop-process.py`。以只读锁定版 app.asar 中的 dsh 目录解包副本为 CLI 安装源，执行 `node tools/m0.5/plugin-manager-headless.mjs target/rt03-cli-release target/debug/dshr.exe target/rt03-admin-delivered.json`。
