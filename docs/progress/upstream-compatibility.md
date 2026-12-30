# UC 候选兼容矩阵

## 2026-12-13 · UC-01 至 UC-11 · in-progress

依据 [S-0003 v1](../spec/0003-upstream-compatibility.md) 和 [UC 计划](../plan/upstream-compatibility.md)。Windows x64，Node 24.14.0 只用于分析，低于候选 CLI 的最低版本。当前环境未找到 Cargo，使用已有 debug 版 dshr-session-log.exe，其 SHA-256 已归档，未验证该二进制与当前源码构建一致。

|角色|Release tag|Commit|CLI 和 Desktop 包版本|
|---|---|---|---|
|当前|dsh-v0.2.2-rc.5|9c2670d3bce5275e0d1610272958121af87787bb|0.2.2-rc.5|
|候选|dsh-v0.3.0-rc.1|bb6cdc38265d7e445b9ae6e18ff025cc918a9b87|0.3.0-rc.1|

两个源码快照来自官方 Git 标签，复用首次调查缓存。npm pack 获取的两个 CLI 压缩包与 [锁定摘要](../../tools/uc/registry.json) 一致。Desktop 只核实源码包版本，候选发行安装包未验。复现见 [开发工具](../../tools/uc/README.md)。

|任务与能力|观察|验收边界|
|---|---|---|
|UC-01、02 版本与装配|Base 99→104，Headless 101→106，Web 198→225。当前 Headless 与 [官方转储](evidence/m0.1/headless-default.yml) 逐行深比较通过|静态配置，包含禁用项|
|UC-03、04 服务与工具|session 同 ID 换包，Native 和 PTC Executor 改为 Registry，DesktopFiles 新增三项 Remote|原包激活与适配待验证|
|UC-05、06 数据|两版官方 Headless 测试模板各 27 条，恢复缺失的 seq 和 time 后经 Rust inspect、转 Zstd、再转 JSONL，逐条结构相等|仅编解码，未验证侧栏派生、旧版回读、写入者、迁移或恢复|
|UC-07、10 报告与门槛|[机器矩阵](evidence/upstream/0.3.0-rc.1/matrix.json) · [差异摘要](evidence/upstream/0.3.0-rc.1/report.md) · [测试](evidence/upstream/0.3.0-rc.1/tests.txt)|四方差分逻辑用合成输入测试。风险条数按观察计数，不能等同缺陷数量|
|UC-08、09 Client 与运行时|Host 协议 4→5，React 开发依赖 18→19|无候选产品构建，未运行生命周期、D-07 进程和性能实测|
|UC-11 首轮演练|报告退出 2，阻止升级|继续锁定 0.2.2-rc.5|

未改产品路径、运行时所有权或用户配置。下一步先核实候选 Desktop 和依赖制品，在满足版本要求的独立环境采集官方动态注册、会话和审批轨迹。完成候选适配后，用同机四方对照补齐其余证据。

## 2026-12-13 · UC-11 · Windows 0.3 开发构建 · in-progress

按用户决定立即接入 dsh-v0.3.0-rc.1，源码 bb6cdc38265d7e445b9ae6e18ff025cc918a9b87，CLI、Desktop 均为 0.3.0-rc.1。Windows stable 包内构建 644b8bfaad077cfdef8e12e9a99185faddc444bc，协议 5，Cordis 4.2.0，Node 24.22.3。已找到 Rust 1.99.1 工具链并成功构建。详见 [S-0003 v1.1](../spec/0003-upstream-compatibility.md)、[复现步骤](../../tools/uc/README.md)和[制品摘要](evidence/upstream/0.3.0-rc.1/development/distribution.json)。

|范围|本轮实测|限制|
|---|---|---|
|CLI|[配置对照](evidence/upstream/0.3.0-rc.1/development/profile.json) Base 104、Headless 106、用户层 108。[插件互操作](evidence/upstream/0.3.0-rc.1/development/plugin-host.json)覆盖原包读取 Rust 写入、标题、检查点及回合中断恢复|通过显式安装路径调用，未替换全局 Node 或 CLI|
|桌面|[测试摘要和二进制摘要](evidence/upstream/0.3.0-rc.1/development/results.txt) 中 old 为 0.2.2-rc.5。两版各通过宿主 23 项、实际预设与技能 2 项。桌面单测 87 项、边界 31 项、UC 10 项通过|默认测试跳过的 174 项中另跑了上述 2 项。其余未全量验收|
|预设|验证 chat 的 Web 和技能范围、PTC 预置技能目录、Cordis 排除列表、预设切换与撤权。旧版静态缓存不适用于新包|0.3 移除独立 working_directory，standard 和 ptc 从 tool-office 换到 tool-document。新文档工具尚未接入，React 19、语法高亮和全部 Client 生命周期未验收|
|运行时|无安装路径覆盖，隔离空白目录启动到退出仅记录 dshr.exe，844 ms 可响应，工作集峰值 97,193,984 字节|单次冒烟结果，未覆盖真实模型交互、故障恢复或性能预算|

开发构建默认从同目录取已准备的 0.3 分发包，保留显式路径优先级。未改系统安装。发布基线仍为 0.2.2-rc.5。运行 `node tools/uc/report.mjs` 返回 2，G1 至 G8 未通过。上述记录没有代替四方差分和独立评审，仍需补齐依赖闭包、动态注册与影响复核、会话跨版读写与恢复、交互进程、同机性能、安装升级与回退。

## 2026-12-13 · UC-11 · 0.3 开发版桌面对话

沿用上节锁定的 dsh-v0.3.0-rc.1、CLI 和 Windows 包。空白启动没有覆盖首次交互。补测发现原内嵌 UI 与新包资源不匹配、设置贡献已删除、账号回调改为中间件、技能增加执行主机查询、协作插件依赖拆分。已修复这些阻断。内嵌渲染器使用从 0.2.2-rc.5 校验并提取的独立 UI 资源包，展示 0.3 实际注册的服务与预设。插件清单服务禁用后同时撤下两个兼容视图。未切换到完整 0.3 React 19 客户端。

|实际操作|证据|
|---|---|
|默认路径启动，输入消息，发送到隔离的本机 Messages 服务，窗口显示流式回复，退出重开后恢复标题及消息|标准模式[回复](evidence/upstream/0.3.0-rc.1/desktop-chat/standard-reply.png)、[重开](evidence/upstream/0.3.0-rc.1/desktop-chat/standard-reopened.png)，聊天模式[回复](evidence/upstream/0.3.0-rc.1/desktop-chat/chat-reply.png)、[重开](evidence/upstream/0.3.0-rc.1/desktop-chat/chat-reopened.png)|
|每次发送时按需启动两个后端 Node 执行器，退出后进程清零。重开时只有 dshr.exe|[Windows Job 记录](evidence/upstream/0.3.0-rc.1/desktop-chat/process.txt)。未观察到官方 Host、监督进程或独立 React Worker|
|标准预设拒绝写入，重开携带历史，第二次仅授权指定文件，读取结果和日志。登录取消、无效回调、有效回调、退出登录及模型配置使用隔离测试服务|[二进制摘要及 22 项集成、87 项单元、31 项边界、两版各 23 项宿主测试](evidence/upstream/0.3.0-rc.1/desktop-chat/tests.txt)及[复现步骤](../../tools/uc/README.md)|

以上验证不使用用户账号、真实云端推理或已有会话。PTC 仍有旧执行器依赖，新文档工具和完整 Client 迁移仍待处理。UC-11 发布验收继续进行。

### 2026-12-13 · UC-11 设置窗口

更正上节的界面兼容范围。原先通用设置仍加载旧 Client，显示其内置的 0.2.2 版本号。现在从 dsh-v0.3.0-rc.1（源码 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，Windows Desktop 0.3.0-rc.1 构建 `644b8bfaad077cfdef8e12e9a99185faddc444bc`）的校验包读取设置组件。其余工作区仍使用兼容资源。模型列表由 GPUI 排版，不提供浏览器拖拽预览。

|验证范围|结果与证据|
|---|---|
|默认启动 `target/debug/dshr.exe`，点击左下角头像|[实机窗口](evidence/upstream/0.3.0-rc.1/settings/settings.png)显示 0.3.0-rc.1。Windows Job 仅记录主进程和打开设置后按需启动的后端 Node 执行器，退出后无残留|
|0.3.0-rc.1 和 0.2.2-rc.5 设置贡献、保存、模型密钥遮罩、关闭和重开|分别运行 `cargo test --locked -p dshr-desktop --bin dshr -- --ignored installed_settings_contributions_without_host installed_settings_window_without_host --test-threads=1`，各通过 2 项。新版断言分组和版本，旧版保留插件清单分页检查|
|桌面运行时边界|`node --test crates/desktop/compat/runtime-boundary.test.mjs` 通过 31 项|

### 2026-12-14 · UC-11 · 全量插件版本与内置 Rust 核对

延续 [UC-11](../plan/upstream-compatibility.md) 和 [S-0003](../spec/0003-upstream-compatibility.md)。开发版使用 `dsh-v0.3.0-rc.1`，源码 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，Windows Desktop 构建 `644b8bfaad077cfdef8e12e9a99185faddc444bc`。DSH 包版本为 0.3.0-rc.1，Cordis 4.2.0，Node 24.22.3。以下结果更新此前只切换设置 Client 的记录。

|范围|结果与复现|
|---|---|
|分发包|按[准备流程](../../tools/uc/README.md)执行 `node tools/uc/stage-windows.mjs`。Desktop 381 个 dsh-* 包、CLI 锁文件 379 个 dsh-* 包全部核验，Windows 实装 378 个，唯一跳过的可选包为 dsh-cua-macos。|
|客户端|[新版索引](../../crates/desktop/compat/desktop-index-0.3.json)校验 110 个 Client 入口。旧索引的 52 个入口中 50 个改读新版，2 个上游删除的设置入口停止加载。保留 61 个 0.2.2-rc.5 Web 渲染辅助文件。新增入口仍由实际装配和权限决定是否启用。运行 `cargo test --locked -p dshr-desktop --bin dshr -- react_archive::`，3 项通过。|
|Rust 与原包接口|[内置工具核对](../../tools/uc/builtin-schemas.mjs)通过。待办两种并行策略、技能、read/write/edit/glob/grep 的定义可复用。Rust 适配账户版本、注册表、预设工具授权、文档技能激活和预览。文档工具检查激活隔离和文件不存在的响应，PTC 检查授权前后 SDK 可见性。未覆盖完整文档转换和 PTC 程序执行。|
|插件和会话|[Profile](evidence/upstream/0.3.0-rc.1/plugins/profile.json) 和 [Plugin Host](evidence/upstream/0.3.0-rc.1/plugins/plugin-host.json) 互操作通过，Base 104 项、Headless 106 项，覆盖挂载、撤销、恢复和原包读取 Rust 写入的记录。|
|桌面|按仓库要求生成 `target/debug/dshr.exe`。运行 `python tools/uc/desktop-chat.py`，标准、聊天预设分别通过本机模拟对话和重开会话，Windows Job 退出无残留。运行时边界测试通过 31 项。|
|最终回归|[23 项通过](evidence/upstream/0.3.0-rc.1/plugins/desktop.txt)，包括插件管理启停、设置保存、主窗口菜单键盘焦点、附件、审批、预设、账户与原生会话。开发构建 SHA-256 为 `FD1C893293D042F929A64E983DA88EB0FFE049C6DF92C74C3FD3773EEEF0F8C7`。|

[原版交互脚本初测](evidence/upstream/0.3.0-rc.1/plugins/initial-ui.txt)通过 62 项，3 项断言失败，12 项超时。适配变更摘要的 cwd、desktopFiles 和复制路径后，[定向复测](evidence/upstream/0.3.0-rc.1/plugins/retest-ui.txt)5 项文件操作均通过。尚有 10 项未通过或未重新验收，涉及附件拖放、命令卡片、模型状态、技能资源和图标、Cordis 卡片、消息引用与反馈、插件管理和旧设置清单。部分脚本仍按旧标签和导航路径查找控件。新版插件管理和设置在 GPUI 窗口用例中单独验证。UC-11 保持 in-progress。

## 2026-12-14 · UC-11 · 10 项交互回归复验

沿用 [UC-11](../plan/upstream-compatibility.md) 和 [S-0003](../spec/0003-upstream-compatibility.md)。上游 `dsh-v0.3.0-rc.1`，提交 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，DSH 包版本 0.3.0-rc.1，Cordis 4.2.0。[定向和全量结果](evidence/upstream/0.3.0-rc.1/plugins/interaction-regression.txt)更新上一条记录，原 10 项全部通过。

|范围|变更与验证|
|---|---|
|输入和消息|拖放浮层与上下文弹层复用宿主 Portal，验证 Escape 关闭。Rust 在当前工作区授权范围内检查文件引用，验证缺失文件、切换会话后的迟到响应、凭据隐藏和消息反馈。|
|命令、模型和技能|按来源事件展示手动压缩摘要。验证重试倒计时、技能文件地址、技能行悬停、展开和查看详情。新版先展开 run_code，再操作技能和 Cordis 子调用。|
|插件与设置|按新版“更多”路径进入实验性插件，验证过期回复失效。核对版本和已移除的清单入口，旧版继续验证分页与搜索。|

将 `DSHR_DESKTOP_DSH` 指向目标分发包的可执行文件，运行 `node --test crates/desktop/compat/check-embedded-react.mjs` 可复测全套。此次按该入口的六个套件分文件并发运行，逐名比对一致，新旧版各 77/77。旧版对照采用本地 0.2.2-rc.5 nightly 缓存，按旧索引逐项校验 243 个文件并按原偏移还原测试资源，仅验证嵌入交互。官方 stable 同版渠道字段不同，未放宽索引校验。本机官方应用 0.3.0-rc.2 不在本次验收范围。

运行时边界 31/31，桌面专项 23/23。执行 `cargo build --locked -p dshr-desktop --bin dshr` 更新开发构建，保留 CEF。未新增用户配置、官方 Host 或独立 React Worker。0.3 草稿装饰仍报告无法读取浏览器 localStorage 卸载标记，原生附件暂存、取消和提交用例通过，未验证异常退出后的草稿附件恢复。UC-11 仍为 in-progress，完整文档转换和 PTC 程序执行未纳入本轮。

## 2026-12-14 · UC-11 · 附件恢复、文档转换和 PTC 程序

对应 [UC-11](../plan/upstream-compatibility.md)、[S-0001 D-07.1b](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) 和 [S-0003 UC-R6](../spec/0003-upstream-compatibility.md)。测试对象为 `dsh-v0.3.0-rc.1`，源码 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，Windows Desktop 构建 `644b8bfaad077cfdef8e12e9a99185faddc444bc`，DSH 包 0.3.0-rc.1，Cordis 4.2.0。[复现步骤](../../tools/uc/README.md#uc-11-草稿文档及-ptc)使用本机模拟模型和真实分发包，三个专项用例均通过。

|验证对象|结果和范围|
|---|---|
|原生草稿|上游 InputHub 使用页面卸载标记报告附件不可用。原生端按工作区和已有会话原子保存暂存引用，不保存原文件路径。测试进程写入文件、图片引用和一条未完成标记后以 86 退出。父进程重读并在后台校验内容，核对顺序、图片预算、跨工作区和会话隔离、缺失、大小不符及清空。Windows 校验前先规范化数据根路径。测试覆盖暂存和恢复逻辑，未强制终止用户桌面，未验证未建会话的首条草稿或未发送正文恢复。|
|标准预设文档工具|通过 TurnCatalog 装配实际文档插件。激活 office 技能之前和同一步调用均被拒绝，下一步成功生成 PDF、重算 XLSX、渲染首页。验证 PDF 文件头、openpyxl 读回公式结果 3、模型收到图像及日志中的附件引用。越界输入被拒绝，下一回合工具仍可用。|
|PTC 预设|修复计划模式声明缺失、直接调用提示缺失和默认持久 REPL 与逐次执行不符的问题。使用上游 run_code 和 inspect，完成 glob、grep、read、拒绝 write 及拒绝越界 grep 共五个子调用，核对 1,500 行中文结果、通知顺序与持久化内容。模型直接调用 grep 被拒绝。测试在私有临时目录运行，未放宽工作区 ACL。|

[最终回归记录](evidence/upstream/0.3.0-rc.1/plugins/compatibility-gaps.txt)包括桌面 25/25（含上述三项）、运行时边界 31/31 和 Core 导入 1/1。相同 77 项嵌入交互在 0.3.0-rc.1 和 0.2.2-rc.5 缓存对照中均通过，草稿装饰不再报告 localStorage 错误。已按锁文件构建开发版，未新增配置入口。UC-11 的三项验证缺口关闭，完整发行验收仍按计划单独跟踪。

## 2026-12-14 · UC-11 · 0.3 渲染资源独立验证

更新此前保留 61 个旧版辅助文件的记录。沿用 [UC-11](../plan/upstream-compatibility.md) 和 [S-0003](../spec/0003-upstream-compatibility.md)。上游 `dsh-v0.3.0-rc.1`，提交 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，Windows build `644b8bfaad077cfdef8e12e9a99185faddc444bc`，DSH 0.3.0-rc.1，Cordis 4.2.0。

|范围|[验证记录](evidence/upstream/0.3.0-rc.1/plugins/renderer.txt)|
|---|---|
|准备和运行|从开发目录移出两份旧缓存后，按[准备说明](../../tools/uc/README.md)重新生成客户端、校验分发包并构建。301 项逐个从同一份 app.asar 读取并校验 SHA-256，含 110 个 Client 入口、59 个 primitives 分块和虚拟列表。当前版本缺失或损坏的条目不回退到旧资源。旧索引仍用于独立基线及共享调用点的摘要匹配。|
|交互|使用 check-embedded-react.mjs 的六组用例和 Rust 测试程序分组并发运行。修复添加应用图标的普通和紧凑样式后，0.3 开发版（render-ui）77/77，独立 0.2.2-rc.5 缓存对照（render-old）77/77。|
|桌面与边界|render-gate 30/30，包括 25 项桌面用例、4 项代码高亮、差异和公式测试及全归档校验。归档单元测试 3/3，runtime-boundary.test.mjs（render-bound）31/31。未新增用户配置入口或运行时进程。|

<a id="uc-12"></a>
## 2026-12-15 · UC-12 · 按 Profile 装配内置 Client

[计划](../plan/upstream-compatibility.md) · [S-0003 v1.2 UC-R7](../spec/0003-upstream-compatibility.md) · [操作说明](../../tools/uc/README.md) · [验证记录](evidence/upstream/0.3.0-rc.1/plugins/dynamic-clients.txt)

上游 `dsh-v0.3.0-rc.1`，提交 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，Windows build `644b8bfaad077cfdef8e12e9a99185faddc444bc`，DSH 0.3.0-rc.1，Cordis 4.2.0。用户同意开放通过 Rust 校验的上游设置项。未新增 CLI 参数、环境变量或本地配置文件字段。

|排查范围|结果与保留边界|
|---|---|
|目录|110 个归档 Client 入口中，78 个在三层内置声明中匹配到 client 包身份。15 个包含 settings 插槽声明（含设置壳），4 个贡献 plugins.item。这些是静态候选数。其余入口包括 API、独立扩展包和其他来源的客户端，不按文件存在自动启用。版本切换要重建目录并检查动态声明。|
|设置|Core 校验 ID、包名和启用状态。复用原有账户、模型、Session Log、快捷键等客户端。跨界面依赖不足时，按 Schema 展示获准的数值、枚举、布尔及语言偏好。保留独立服务的 Schema 授权，通用控件不开放秘密、复杂对象或任意文本。保存语言偏好不代表原生窗口已完整本地化。|
|插件管理|由插槽发现 Agent Loop、Shell、Subagent、Web Search。后两者通过受限表单展示可编辑字段，未伪造远程模型、凭据或网络服务。未接入子路径配置和完整的专用编辑器。|
|输入栏和工作区|根据插槽、服务与 Profile 屏蔽项筛选并延迟加载输入插件。设置、快捷键、插件管理、计划、任务、子代理和右侧栏入口响应禁用。审批、提问、工具卡、消息、文档预览等已有专用桥接仍需明确的宿主接口，不能只凭静态声明新增操作。0.2.2 保留原有对照清单。|
|验证|dyn-reg2 为六组嵌入交互 79/79，dyn-old2 为 77/77，跳过两项 0.3 专用用例。dyn-work 复测多插件同屏、单项写入与替换后移除，以及子代理限额卡。修复按条目选择时误渲染全部列表的问题。dyn-bound2 为目录、注册生命周期和运行时边界 41/41。dyn-unit2 通过 5 项，另 1 项真实归档测试计入 dyn-gate2 的 31/31。开发窗口正常关闭后执行锁定构建成功。|

## 2026-12-15 · UC-12 · Agent 预设页补验

补充 [UC-12](../plan/upstream-compatibility.md) 的装配验证。上游 `dsh-v0.3.0-rc.1`，提交 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，Windows build `644b8bfaad077cfdef8e12e9a99185faddc444bc`，DSH 0.3.0-rc.1，Cordis 4.2.0。

|范围|[验证记录](evidence/upstream/0.3.0-rc.1/plugins/agent-preset-settings.txt)|
|---|---|
|预设装配|前次目录识别 ui-agent-preset 后缺少 sessions 和 remote.agentPresets，未实际挂载。现使用原包 settings.section，按输入栏同一份 Profile 生成目录。内置项保留原版名称、说明和配置查看，自定义项只返回公开元数据。默认值写入仅允许有效模式，沿用修订校验，禁用后拒绝请求。|
|交互与保存|嵌入交互 80/80，增加配置预览关闭后再选择 PTC 的定向验证。真实 GPUI 测试发现切换预设时重置设置页，修正为只刷新预设菜单和输入栏。7 项定向回归通过，另复跑窗口测试通过。验证五种内置模式、保存后停留在预设页、重开读回、关闭代码工作视图后隐藏 PTC。未修改用户的默认预设。|


## 2026-12-17 · 0.2.2-rc.5 退役与 Rust 质量门禁收严 · done

对应 [S-0003 v1.3](../spec/0003-upstream-compatibility.md)、[UC 锁定清单](../../tools/uc/registry.json) 与 [质量门禁](../../tools/quality-gate.ps1)。排查“更多 -> 模型 -> 添加自定义模型”崩溃并收严工作区 Rust 代码质量门禁，随后完成 `0.2.2-rc.5` 兼容基线退役。上游基线升级为 `dsh-v0.3.0-rc.1`（提交 `bb6cdc38265d7e445b9ae6e18ff025cc918a9b87`，Windows 构建 `644b8bfaad077cfdef8e12e9a99185faddc444bc`，Cordis `4.2.0`，Host 协议 `5`），`dsh-v0.2.2-rc.5` 移入 `previous`。

- **Rust 质量门禁与清理**：工作区 [Cargo.toml](../../Cargo.toml) 启用 `[workspace.lints]`（`unsafe_op_in_unsafe_fn = "deny"`、`clippy::correctness = "deny"`、`clippy::suspicious = "deny"`）并在四个 crate 继承；消除全量 `clippy` 与 `rustc` 告警；将 [tools/quality-gate.ps1](../../tools/quality-gate.ps1) 收严为无条件执行 `cargo fmt --check`、`cargo clippy --offline --locked --workspace --all-targets -- -D warnings`、`cargo test --offline --locked --workspace --lib` 及 Node 边界/目录门禁。
- **0.2.2-rc.5 退役与自定义模型修复**：
  - 修复自定义模型面板在表单弹窗切换及模型能力复选框渲染中的崩溃，并补齐折叠侧边栏“新建会话”标题按钮的纯图标透明样式（清除折叠态下卡片类名）。
  - 统一桌面嵌入资源索引为 [desktop-index-0.3.json](../../crates/desktop/compat/desktop-index-0.3.json)（删除 `react-embedded-index.json`、`globalThis.dshrClients03` 与旧 `0.2.2` 模块分发分支），移除产品路径 `stock_turn` 静态回退与 `plugin-host`/`agent-core`/`desktop` 中的 `0.2.2-rc.5` / `4.1.0` 双版本分支。
  - 未新增用户可配置入口，继续满足 [S-0001 D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) 单一 `dshr.exe` 运行时边界。

|验证命令|结果|
|---|---|
|`powershell -NoProfile -ExecutionPolicy Bypass -File tools/quality-gate.ps1`|通过（`fmt --check`、`clippy --all-targets -- -D warnings`；`--lib`: `agent-core` 32/32+1 忽略、`plugin-host` 11/11+12 忽略、`session-log` 5/5+1 忽略；`node --test` 36/36）|
|`cargo test --offline --locked -p dshr-desktop --bin dshr`|通过（93 passed，0 failed，181 ignored）|
|`node tools/uc/builtin-schemas.mjs`|通过（todo/skill/filesystem/document 与 PTC 调度校验）|
|`DSHR_DESKTOP_DSH=target\debug\dsh-0.3.0-rc.1\DeepSeek Harness.exe` 下运行 3 项 `--ignored` 桌面集成测试|通过（`installed_settings_window_without_host`、`installed_preset_declarations_ignore_legacy_grants`、`installed_renderer_verifies_every_entry_from_one_archive`，3/3）|
|`DSHR_DESKTOP_DSH=target\debug\dsh-0.3.0-rc.1\DeepSeek Harness.exe` + `node --test crates/desktop/compat/react-workspace.test.mjs`|通过（33/33）|
|`cargo build --offline --locked -p dshr-desktop --bin dshr`|已重新生成 `target/debug/dshr.exe` 并保留同目录 CEF 运行文件及 `dsh-0.3.0-rc.1`|

## 2026-12-24 · 基线切换至 DSH 0.3.0-rc.5（新分支 `uc/dsh-0.3.0-rc.5`） · done

基于 `M1-v0`（`b18ae16`）新建分支 `uc/dsh-0.3.0-rc.5`，按 [S-0003 v1.4](../spec/0003-upstream-compatibility.md) 将活动兼容基线从 `dsh-v0.3.0-rc.1` 切换至最新的 0.3 RC **`dsh-v0.3.0-rc.5`**：

- **锁定版本与摘要**：
  - Git tag / commit：`dsh-v0.3.0-rc.5` / `42235f1263a2e7bd2e07617d27f498dcbb77a261`（`dsh-v0.3.0-rc.1` 移入 `previous`）
  - CLI npm：`@deepseek-ai/dsh@0.3.0-rc.5`（integrity `sha512-EhmlJGikusfAdsk1JNXL6xZB56KL534ABYAzPFAX+/iRoiJuWrFE1ODtIp3goasOMCK6bVOShf0CNhHvO3K85g==`），`node-win-x64@24.22.3`
  - Windows Desktop stable 安装包：`deepseek-harness-0.3.0-rc.5-win-x64.exe`（SHA-512 `4yCg1u5eZXULCDoK/B628OdpjNvcCWxz1aKSPz2rjsPCGxCPwSFj8DII0vpZb49oniVvpO3u+Embvk47gbeiXA==`），构建提交 `2166715e06e8545311716ac63f070f8ee8edcb19`，`exeHash` `d7a480e68dd9577b48ffd57d6bf3989af00d7e9843f523caae09e7f375a5a0c1`，`asarHash` `dcba596dba0a2658307a1565ff0bce2b01303d826e6b8fe52d977cff6eda4e96`
  - 运行时与包规模：Host 协议 `5`、Cordis `4.2.1`（原 `4.2.0`）、Node `24.22.3`、pnpm `11.28.5`、`schemastery` `3.20.1`、`cosmokit` `1.10.1`；Desktop 含 `380` 个 `dsh-*` 包（移除 `dsh-cua-bundle`）、CLI 锁文件含 `378` 个 `dsh-*` 包（新增 `dsh-cua-animations`）、`111` 个 Client 入口、`60` 个 primitives 分块
- **主要适配**：
  - 将 `0.3.0-rc.5` 新增的 `dsh-web-app/cua.patch.yml` 纳入 [desktop-index.mjs](../../tools/uc/desktop-index.mjs)，并在 [desktop_profile.rs](../../crates/plugin-host/src/desktop_profile.rs) 白名单加入 `process.platform !== 'darwin'` 与 `process.platform !== 'darwin' && process.platform !== 'win32'` 两条静态条件。
  - 更新 `crates/plugin-host/src/`（`profile.rs`、`tools.rs`、`model.rs`、`desktop-settings.mjs` 及 13 个 `.mjs` 与 4 个工具 schema 版本号）、`crates/agent-core/src/`（`account.rs`、`skills_cli.rs`）、`crates/desktop/src/`（`compatibility_host.rs`、`titlebar.rs`、`react_archive.rs`、`menu.rs`、`react_workspace_window_tests.rs`）、`tools/uc/`、`tools/m0.3/`、`tools/m0.5/`、`tools/m1.2/parity/` 的版本/提交/依赖锁定。
  - 更新 8 个变更 Client 入口的 SHA-256 摘要，并经 `node crates/desktop/compat/build-react-approval.mjs` 重新生成 `desktop-index-0.3.json`、`client-registry-0.3.json`、`react-approval.bundle.cjs`、`react-libnode.bundle.cjs`。
  - 未新增用户可配置入口，继续满足 [S-0001 D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) 单一 `dshr.exe` 运行时边界。

|验证命令|结果|
|---|---|
|`node tools/uc/stage-windows.mjs` + `git diff --no-index --ignore-cr-at-eol crates/desktop/compat/desktop-index-0.3.json target/uc/desktop-index.json`|通过（无差异）|
|`& target/uc/rc5/node_modules/node-win-x64/bin/node.exe tools/uc/builtin-schemas.mjs`|通过（todo/skill/filesystem/document 与 PTC 调度校验）|
|`node --test tools/uc/uc.test.mjs tools/uc/client-registry.test.mjs tools/m1.2/parity/compat-gap-audit.test.mjs` + `crates/desktop/compat/runtime-boundary.test.mjs`|通过（UC/registry/audit 全通过，`runtime-boundary` 34/34 通过，sandbox 外）|
|`node crates/desktop/compat/check-embedded-react.mjs`（`dsh-0.3.0-rc.5`）|通过（86/86）|
|`node tools/m0.5/profile-interop.mjs target/uc/rc5 target/debug/dshr.exe`|通过（Base 104、Headless 106、用户层 108）|
|`cargo test --offline --locked --workspace --lib`|通过（`agent-core` 36/36、`embedded-node` 2/2、`plugin-host` 11/11、`session-log` 5/5）|
|`cargo test --offline --locked -p dshr-desktop --bin dshr`|通过（106 passed，0 failed，191 ignored）|
|`RUST_MIN_STACK=16777216 cargo test --offline --locked -p dshr-desktop --bin dshr -- --ignored installed_settings_window_without_host installed_settings_contributions_without_host installed_account_flow_without_host installed_renderer_verifies_every_entry_from_one_archive installed_turn_bindings_without_host installed_live_preset_catalog installed_preset_declarations_ignore_legacy_grants --test-threads=1`|通过（7/7）|
|`cargo build --offline --locked -p dshr-desktop --bin dshr`|已更新 `target/debug/dshr.exe`，同目录 CEF 运行文件与 `dsh-0.3.0-rc.5` 均完整保留|

说明：`tools/m0.3/plugin-host-interop.mjs` 在本机因缺少 PowerShell 7 `pwsh.exe` 报 `ENOENT`（仅 Windows PowerShell 5.1）；`cargo clippy` 检查 `dshr-plugin-host` 无告警，在未改动的 `crates/css-layout/src/normalize.rs:401` 报 1 处既有 `clippy::collapsible_if`。`cargo fmt --check` 亦仅报未改动文件的既有格式差异。

### 2026-12-24 补充 · 0.3.0-rc.5 视觉与 Windows Sandbox 11 用例 BBox 复核

- **CSS / 布局 / BBox 套件**：`cargo test --offline --locked -p dshr-css-layout` 通过 **45/45**；JS 回归套件（`react-css`、`react-css-layout`、`react-layout`、`react-tool-cards`、`react-workspace`、`react-input`、`runtime-boundary`、`bbox-parity`、`compat-gap-audit`）通过 **163/163**。
- **Windows Sandbox 11 用例实机复核**（输出目录 [output](../../.tmp/desktop-parity/732685dcbbe9461a9ed69987598ac5ee/output)，临时 `.tmp/dshr-parity-probe.exe` 已清理，默认 [target/debug/dshr.exe](../../target/debug/dshr.exe) 已恢复为无探针构建）：
  - `exit.txt`：`0`；`native-stderr.log`：`0 bytes`；`native activeAtDrain`：`0`（仅 `dshr.exe` ×8、`OpenConsole.exe` ×1、`cmd.exe` ×1，零 `DeepSeek Harness.exe`）。
  - `summary.json` **`native` 行为断言：`11/11 PASS`**（`original 04` 因既知视口宽度差异为 `FAIL`；`summary.json` 汇总层 `runtime: FAIL` 仍为既有 `runtime_ok()` 对多自承载 `dshr.exe`/`OpenConsole.exe`/`cmd.exe` 的规则限制）。
  - `bbox-summary.json`（15 帧）：**`totalNativeViolations = 0`**；`case 09` 的 `missingCritical: ["control:permission.trigger", "control:composer.send"]` 与 `M1.3-CL-03` 基线一致（设置弹窗遮挡底层输入框，未暴露被遮挡控件）。
  - 关键坐标与 `M1.3-CL-03` 基线完全一致：`native-04` `button:会话面板` `28×28`（`x=1177.14`）、`header.more` `x=1213.14`、`header.corner` `x=1249.14`；`native-09` `dialog:settings` `824×620.57`（`x=232.57, y=60`）、`button:模型` `188×40`、`button:关闭` `28×28`；`native-12` `region:sidebar.files` `579.43px`、`button:README.md` `571.43px`。
- **人工视觉检查（4 张截图）**：
  - `verify-fullscreen.png`：右侧栏全屏“开始”页三张快捷卡片（工作区文件/新建终端/浏览器）居中清晰、无叠压裁切；外侧可见窄黑边（VM 截图边框/全屏窗口边缘现象，内部 UI 完整）。
  - `verify-split.png`：左栏（`deepseek HARNESS`、导航、工作区、`设置`）、中栏（对话历史、Unicode emoji、复制、`已完成，用时 1秒`、输入框与发送栏）及右栏双分屏布局干净无叠压；双分屏窄列下副标题自然截断。
  - `verify-file-preview.png`：`README.md` 标签、路径栏与 Markdown 预览排版清晰。
  - `verify-terminal.png`：`>_ cmd.exe` 标签与实时终端光标正常渲染，无错位与遮挡。

### 2026-12-24 补充 · 修复 Taffy 0.9.0 flex `gap + margin: auto` 折叠与 BBox 间距盲区

- **根因**：上游 `taffy 0.9.0`（`src/compute/flexbox.rs:1649-1706`）在 `distribute_remaining_free_space` 中，当 `free_space > 0 && num_auto_margins > 0` 时仅将剩余空间分配给 `auto` margin 并跳过设置 `child.offset_main = gap` 的 `else` 分支，导致同一单行 flex 容器内所有主轴 `gap` 清零（左侧导航“插件”“自动化任务”因右侧尾部元素带 `margin-left: auto` 而丢失 6px 图标文字间距，“更多”“设置”不受影响）。同时 `bbox_probe` 此前未上报按钮内部非图标子节点，`bbox-parity.mjs` 亦无 flex 行间距断言。
- **通用修复**：
  - [crates/css-layout/src/solver.rs](../../crates/css-layout/src/solver.rs)：新增 `compute_flexbox_layout_with_auto_margin_gap_fix`，在 `RunMode::PerformLayout`、单行 `FlexWrap::NoWrap`、`gap > 0` 且命中上述 Taffy 分支时（依据 `taffy 0.9.0` `geometry.rs:251-267` 物理 margin 映射判定），按布局行顺序补回 `k * gap_main` 并更新 `content_size`。
  - [crates/desktop/src/react_host.rs](../../crates/desktop/src/react_host.rs)：在 GPUI `Div` fast path 新增 `row_auto_margin_spacer_gap`，抽取共享 `is_hidden_by_hover_display`，在存在可见流内 `marginLeftAuto`/`marginRightAuto` 子节点的单行 flex row 上清除 `gap_x` 并在相邻流内可见子节点（含 `node.svg`/`node.text`）间插入固定 `div().w(px(gap_x)).flex_none()` 占位。
  - [crates/desktop/src/bbox_probe.rs](../../crates/desktop/src/bbox_probe.rs) / [crates/desktop/src/react_host.rs](../../crates/desktop/src/react_host.rs) / [tools/m1.2/parity/bbox-parity.mjs](../../tools/m1.2/parity/bbox-parity.mjs)：为 `BoxSource` 增加可选 `flexParentId` / `flexRowGap`，上报单行 flex-row 直接流内子元素（轻量 `flex-item` 或附加到已有 probe），并在 `auditSingleSnapshot` 新增通用 `collapsed-flex-gap` 检查（跳过 `flex-item` 的 `out-of-viewport` 与线框叠层噪音）。
- **验证结果**：
  - Rust：`cargo test --offline --locked -p dshr-css-layout` **50/50**（含 5 条新增 row / 空尾部 / 负自由空间 / column / row-reverse 回归）；`cargo test --offline --locked -p dshr-desktop --bin dshr` **107/107**（192 ignored）；隐藏窗口 `RUST_MIN_STACK=16777216 ... -- --ignored flex_row_gap_preserved_with_auto_margin_and_bbox_tags --test-threads=1` **1/1**。
  - JS：`bbox-parity.test.mjs` **11/11**（含新增 `collapsed-flex-gap` 正反例）、`compat-gap-audit.test.mjs` **2/2**（无新增哈希类名覆写）、`runtime-boundary.test.mjs` **34/34**。
  - Windows Sandbox 11 用例实机复核（输出目录 [output](../../.tmp/desktop-parity/fb9fdf7d87d642fbbb4749af6fafd7ba/output)，临时 `.tmp/dshr-parity-probe.exe` 已删除，默认 [target/debug/dshr.exe](../../target/debug/dshr.exe) 已恢复为无探针构建）：`exit.txt = 0`、`native-stderr.log = 0 bytes`、`activeAtDrain = 0`（`dshr.exe` ×8、`OpenConsole.exe` ×1、`cmd.exe` ×1，零 `DeepSeek Harness.exe`）、`summary.json` **`native 11/11 PASS`**、`bbox-summary.json`（15 帧）**`totalNativeViolations = 0`**（含新增 `collapsed-flex-gap` 检查）。
  - `native-01-bounds.json` 坐标：`button:插件` 图标 `x=20..36`、文本 `x=41.71`（gap `5.71` logical px）；`button:自动化任务` 图标 `x=20..36`、文本 `x=41.71`（gap `5.71` logical px）；`button:更多` 图标 `x=20..36`、文本 `x=42.29`（gap `6.29` logical px）。
  - `verify-split.png` 视觉像素实测（1.75× DPI，`2280×1320`，对比修复前 [732685dcbbe9461a9ed69987598ac5ee](../../.tmp/desktop-parity/732685dcbbe9461a9ed69987598ac5ee/output/verify-split.png)）：`插件` `73→75 (2px)` 变为 `73→85 (12px)`，`自动化任务` `73→78 (5px)` 变为 `73→88 (15px)`，与 `更多`（`71→86, 15px`）和 `设置`（`73→86, 13px`）垂直对齐且视觉间距一致。

### 2026-12-24 补充 · 托管页面滚动性能优化（视口裁剪 / 布局缓存 / 跳过隐藏主列）

- **改动**：
  - [crates/desktop/src/react_host.rs](../../crates/desktop/src/react_host.rs)：为 `Node` 增加 `OnceLock<NodeCullMeta>` 并在 `PatchTree::apply` 预计算子树规模与 `pinned`/`has_hover_display` 标记；抽取共享 `apply_box_margins`（保留负横向 margin 与 `clamp_h_margin`）；新增通用 `SCROLL_CULL_CACHE`（上限 64）+ `MeasureFlowItem` 实现纵向 `flex-col` 实测高度视口裁剪与屏幕外 overscan 跳过 `paint`（渲染探针/拖拽/portal/menu/zoom 路径自动绕过）。
  - [crates/desktop/src/react_css_layout.rs](../../crates/desktop/src/react_css_layout.rs)：新增 bounded LRU `CSS_LAYOUT_CACHE`（上限 512，按 `node_ptr`、`scale_q`、`child_ids` 与 `(final_w_q, final_h_q)` 命中缓存），跳过稳态/滚动帧的重复 `layout_as_root` 与 `LayoutSolver::solve`，并在 `paint` 阶段按 `content_mask` 裁除屏幕外子项。
  - [crates/desktop/src/conversation.rs](../../crates/desktop/src/conversation.rs)：提前计算 `show_main_column`，在插件页/全屏右栏等隐藏会话主栏时跳过 `transcript`、`composer` 与 `trajectory` 构造。
  - [crates/desktop/src/react_svg.rs](../../crates/desktop/src/react_svg.rs)：`POLYCHROME_CACHE_LIMIT` 由 `256` 扩至 `512` 并改为 LRU 命中更新顺序。
- **验证结果**：
  - Rust：`cargo test --offline --locked -p dshr-desktop --bin dshr` **107/107**（194 ignored）；隐藏窗口 `RUST_MIN_STACK=16777216 ... -- --ignored`：
    - `scroll_culling_preserves_geometry_and_skips_offscreen_subtrees` **PASS**（75 张插件卡片含 `-8px` 负横向 margin，`max_h = 5456.0 → 5456.0` 零漂移，10 帧共裁剪 `520` 个子树 + 跳过 `230` 个 overscan `paint`，debug 模式平均单帧 `13.91ms`，视口 `900→680` 缩放后宽度精确更新为 `632.0`）。
    - `css_layout_element_caches_solves_across_frames_and_invalidates_on_resize` **PASS**（冷启动未命中 → 重复帧命中 `intrinsic` 与 `live` 缓存 → resize 正确失效重算）。
    - `flex_row_gap_preserved_with_auto_margin_and_bbox_tags` **PASS**。
  - JS：`bbox-parity.test.mjs` **11/11**、`compat-gap-audit.test.mjs` **2/2**、`runtime-boundary.test.mjs` **34/34**。
  - Windows Sandbox 11 用例实机复核（输出目录 [output](../../.tmp/desktop-parity/03fcf1e88cad4a3a893a556197790b5d/output)，临时 `.tmp/dshr-parity-probe.exe` 已清理，默认 [target/debug/dshr.exe](../../target/debug/dshr.exe) 已恢复为无探针构建）：`exit.txt = 0`、`native-stderr.log = 0 bytes`、`activeAtDrain = 0`（`dshr.exe` ×8、`OpenConsole.exe` ×1、`cmd.exe` ×1，零 `DeepSeek Harness.exe`）、`summary.json` **`native 11/11 PASS`**、`bbox-summary.json`（15 帧）**`totalNativeViolations = 0`**。

## 2026-12-29 · 基线切换至 DSH 0.4.0-rc.2（新分支 `uc/dsh-0.4.0-rc.2`） · done

基于 `uc/dsh-0.3.0-rc.5`（`0110f62`）新建分支 `uc/dsh-0.4.0-rc.2`，按 [S-0003 v1.5](../spec/0003-upstream-compatibility.md) 将活动兼容基线从 `dsh-v0.3.0-rc.5` 切换至 **`dsh-v0.4.0-rc.2`**：

- **锁定版本与摘要**：
  - Git tag / commit：`dsh-v0.4.0-rc.2` / `29eacede0b60be1d4943f53ab40854d55a207ffd`（`dsh-v0.3.0-rc.5` 移入 `previous`）
  - CLI npm：`@deepseek-ai/dsh@0.4.0-rc.2`（integrity `sha512-n5YMXGD3N7V6EtogLmrHo7zGZvLMU6NbLnDn5yFBEaZAyGocSGbWIiLa/Yr0mksP9BAbniGJtEMszHIwIQPNyg==`），`node-win-x64@24.22.3`
  - Windows Desktop stable 安装包：`deepseek-harness-0.4.0-rc.2-win-x64.exe`（SHA-512 `UrTaI7TfAHenK88covf2IoxVvFjFnkfbeoSuFQjeGm+0EDhT75WalmYPaPDjt78afMMyEG87qJ/MZHF+5zbRVA==`），构建提交 `327753d5d26552086d3a6d962d16abc45eea6434`，`exeHash` `fb6a8253a1c83107cb7edcdf51922e9b3b31ba9205848d7fd3be448979f10b0c`，`asarHash` `d2be2659c803b0e228b45b58b3cfd4db1bf015e3885ac298a288ec99a401f5d4`
  - 锁定依赖入口摘要：`cordis-plugin-timer/lib/index.js` SHA-256 `700b7ad5393c26ec212321b9512a37ad6606a18559e1fc3d92719fc8867a58eb`；`dsh-client-shortcuts/lib/protocol.js` SHA-256 `26983cd4712277d2b79d33f1ad0f2d078920079030298e4a8f2b7d63b6148ef3`（未变）
  - 运行时与包规模：Host 协议 `5`、session `4`（`origins`: `['subagent', 'side', 'rewind']`）、Cordis `4.3.0`（原 `4.2.1`）、`schemastery` `3.21.0`、`cosmokit` `1.11.0`、Node `24.22.3`、pnpm `11.28.5`；Desktop 含 `383` 个 `dsh-*` 包、CLI 锁文件含 `381` 个 `dsh-*` 包、`114` 个 Client 入口、`60` 个 `ui-primitives` 文件（59 个分块 + `client.js`）
- **主要适配**：
  - **索引与版本锁定**：将 `tools/uc/client-registry.mjs` 服务键正则扩展为 `[\w.:-]+`（适配 Cordis `4.3.0` `:` 服务名）；将 `client-registry-0.3.json` / `desktop-index-0.3.json` 迁移为 `client-registry-0.4.json` / `desktop-index-0.4.json` 并删除旧索引及已移除的 `react-workflow-run.mjs`；更新 `desktop_profile.rs` 静态 `disabled: !!js` 白名单、`desktop-settings.mjs`（`schemastery 3.21.0` / `cosmokit 1.11.0`）、`react_archive.rs`（`111 → 114`）、`builtin-schemas.mjs`、`stage-windows.mjs`、`desktop-index.mjs`、`profile-interop.mjs` 及 55 个变更 Client 入口 SHA-256。
  - **Cordis 4.3.0 与拆分包**：适配 `std:timer` 与 `normalizeServiceName`（`react-client-context.mjs`、`react-cordis-context.mjs`、`react-cordis-realm.mjs`、`react-cordis.test.mjs`）；适配拆分后的 `@deepseek-ai/dsh-client-input-trigger` 与 `@deepseek-ai/dsh-client-commands`（`react-registry.mjs`、`react-input.mjs`、`react-host.mjs` 自动加载 `dsh-client-commands/client`）。
  - **PTC 与退役包**：移除 `team.mjs` / `team_cli.rs` 中上游已拒绝的 `executionMode: 'per-call'` 遗留字段；移除 `dsh-client-ui-workflow-run` 挂载（`react-tool-cards.mjs` 退回 `() => null`）。
  - **桌面托管兼容修复**：
    - `react-host.mjs`：从 `ui-primitives` 编译 `RetryLabel`、`useRetryNotice`、`FailureNotice`；补充 `document.documentElement.{get,set,remove}Attribute` 与 `component()` 沙箱 `Element`/`Node`/`HTMLElement` 全局定义（修复 `ui-primitives` `blur` 监听器 `ReferenceError: Element is not defined`）。
    - `react-css.mjs`：泛化 `max-width: min(...)` 解析以支持 `--dsh-chat-bubble-max-width`；保留既有 `viewportMinWidth` / `maxWidth` 解析。
    - `react-workspace.mjs`、`react-workspace-picker.mjs`、`react-sidebar-settings.mjs`、`react-sidebar-navigation.mjs`、`react-sidebar-right.mjs`、`react-session-panel.mjs`、`react-shortcut-reference.mjs`：适配 `searchSessions` 异步生成器协议、挂载 `workspace.edit-project` 弹层、补齐 `locale` 回退 `delete: '删除'`、透传 `conversation.hero.headline` 插槽（修复 `0.4.0-rc.2` 欢迎标题缺失）、补齐 `reflect` / `useTheme` / `useHeaderActionCount` / `useSearchRetry*` / `useWorkspaceMark` / `formatRegisteredShortcut` / `useEnvironments` / `useUnavailableDirectories`（`Set`）/ `useRemoteAccess` / `checkFolders`。
    - `react-work-docks.mjs`、`react-composer.mjs`、`react-draft-decorations.mjs`：从校验后的 `dsh-client-ui-conversation` 动态读取 `ReferenceChip_module_css_default` 驱动草稿引用芯片样式（零硬编码哈希类名与像素魔法数）。
    - `react-file-menu.mjs`、`react-file-preview.mjs`、`react-review.mjs`、`react-user-text.mjs`、`react-skill.mjs`、`react-input.mjs`：适配 `WorkspaceLocation`（`{ path, hostId? }`）、补齐 `useSession` / `useProjection` / `projections.faceOf` / `executionWorkingDirectory`，归一化 `agentTeams.setEnabled` 错误对象为 `Error` 并为 `emptySettings` 提供异步 `set`。
    - `compat-gap-audit.test.mjs`：仅更新上游 CSS 引入的预算（`subgridCount` 4→6、`droppedLayoutProps` 4→5、`unparsedLayoutValues` 26→32），`hashedOverrideCount` 保持 **`53`**（零新增哈希覆写），`nonSubgridUnparsed` 保持 `[]`。
  - 未新增用户可配置入口，继续满足 [S-0001 D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) 单一 `dshr.exe` 运行时边界。

|验证命令|结果|
|---|---|
|`node tools/uc/stage-windows.mjs` + `git diff --no-index --ignore-cr-at-eol crates/desktop/compat/desktop-index-0.4.json target/uc/desktop-index.json`|通过（0 差异）|
|`& target/uc/rc402/node_modules/node-win-x64/bin/node.exe tools/uc/builtin-schemas.mjs`|通过|
|`node --test tools/uc/uc.test.mjs tools/uc/client-registry.test.mjs tools/m1.2/parity/compat-gap-audit.test.mjs`|通过（12/12；`hashedOverrideCount = 53`，零新增哈希覆写）|
|全部 9 组桌面 JS 兼容套件（`react-approval`、`react-cordis`、`react-layout`、`react-input`、`react-questions`、`react-composer`、`react-tool-cards`、`react-workspace`、`runtime-boundary`，指向 `dsh-0.4.0-rc.2`）|通过（133/133）|
|`node crates/desktop/compat/check-embedded-react.mjs`（`PATH` 前置 `target/debug`，`DSHR_DESKTOP_DSH` 指向 `dsh-0.4.0-rc.2`）|通过（86/86）|
|`node tools/m0.5/profile-interop.mjs target/uc/rc402 target/debug/dshr.exe`|通过（Base 109、Headless 111、用户层 113，`nativeAndOriginalHistoryEqual: true`）|
|`cargo test --offline --locked --workspace --lib`|通过（`agent-core` 36/36 + 1 忽略、`embedded-node` 2/2、`plugin-host` 11/11 + 12 忽略、`session-log` 5/5 + 1 忽略）|
|`cargo test --offline --locked -p dshr-desktop --bin dshr`|通过（116 passed，0 failed，196 ignored）|
|7 项真实归档 `--ignored` 桌面集成测试（`installed_account_flow_without_host`、`installed_settings_contributions_without_host`、`installed_settings_window_without_host`、`installed_turn_bindings_without_host`、`installed_preset_declarations_ignore_legacy_grants`、`installed_live_preset_catalog`、`installed_renderer_verifies_every_entry_from_one_archive`）|通过（7/7）|
|`cargo build --offline --locked -p dshr-desktop --bin dshr`|已更新 [target/debug/dshr.exe](../../target/debug/dshr.exe)，同目录保留 `dsh-0.4.0-rc.2`|

说明：`cargo clippy --offline --locked --no-deps -p dshr-agent-core -p dshr-plugin-host -p dshr-session-log -- -D warnings` 零告警通过；`dshr-desktop` 与 `dshr-css-layout` 仅在未改动文件存在既有 clippy 提示（`markdown_view.rs`、`react_css_layout.rs`、`react_protocol.rs`、`react_questions.rs`、`conversation.rs`、`crates/css-layout/src/normalize.rs:457`）。另：`compat-gap-audit` 日志中出现既有 `shortcut.reference` `Cannot read properties of undefined (reading 'join')` 边界告警，不影响 `react-workspace.test.mjs` 的快捷键速查用例通过，后续可单独排查。
