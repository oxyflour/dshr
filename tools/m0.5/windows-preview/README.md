# DSHR Windows x64 试用版

解压到单独的文件夹，打开 PowerShell。默认示例无需网络、API Key 或 Node。脚本在临时目录创建示例文件、技能和会话，执行 `glob`、`grep`、`read`、`write`、`edit`、`skill`、`working_directory` 和 `todo_write`，再校验重启续跑、导出副本和 Headless JSON Lines 输出。

```powershell
.\try.ps1
```

## 试用原版文件工具和真实模型

准备 Node 24 和锁定的 DSH npm 包 `@deepseek-ai/dsh@0.2.2-rc.5`。`$dsh` 指向包含 `node_modules` 的安装目录。已有同版本安装时可以直接使用。指定安装目录后，离线脚本会使用原包的 `read`、`write`、`edit`、`skill`、`working_directory` 和 `todo_write`，并从历史读回结果。

需要新安装时，在独立目录安装锁定版本。

```powershell
$dsh = Join-Path $env:LOCALAPPDATA 'dshr-preview\dsh-0.2.2-rc.5'
New-Item -ItemType Directory -Path $dsh -Force | Out-Null
npm.cmd install --prefix $dsh --ignore-scripts --no-audit --no-fund --save-exact '@deepseek-ai/dsh@0.2.2-rc.5'
```

```powershell
.\try.ps1 -DshInstall $dsh
```

使用真实模型时，在当前 PowerShell 环境设置 `DEEPSEEK_API_KEY`，然后指定工作区和会话目录。先用一个小型示例工作区试用。

使用显式 DSH profile 时，`llm-deepseek.config.apiKeyEnv` 可以选择当前进程中另一个凭据变量，`llm-deepseek.config.baseURL` 可以指定该凭据用于哪个 Messages 服务。省略这两项时分别使用 `DEEPSEEK_API_KEY` 和 `DEEPSEEK_BASE_URL`，地址也可省略以使用官方默认服务。配置里保存变量名，凭据值留在进程环境。

```powershell
$workspace = (Get-Location).Path
$sessions = Join-Path $env:TEMP 'dshr-preview-sessions'
.\dshr.exe run --data-dir $sessions --session demo --workspace $workspace --allow-tool glob --allow-tool grep --allow-tool read -- '在工作区里搜索 README 文件，然后读取前 20 行。'
.\dshr.exe history --data-dir $sessions --session demo
.\dshr.exe projections --data-dir $sessions --session demo
```

继续对话时复用同一会话 ID 和数据目录。`Ctrl+C` 停止当前回合。需要试用旧会话时，先复制原数据根目录，再将 `--data-dir` 指向副本。搜索、文本读取和会话存储分别可用 `--search-backend dsh`、`--read-backend dsh` 和 `--persistence dsh` 切换到锁定原包。切换时加 `--dsh-install $dsh`，沿用相同工作区、数据目录和会话 ID。

### Headless 使用现有 Cordis profile

用 `dshr.exe headless --profile FILE --json -- TASK` 运行任务。`FILE` 是现有的 DSHR JSON profile，其中 `dshInstall` 指向锁定安装，`dshProfile.name` 为 `headless`，`dshProfile.home` 指向已初始化的 DSH Home，`dataDir` 指向会话目录。继续任务时沿用原工作区和数据目录，通过 `--session-id` 指定首条 JSON 事件给出的会话 ID。

标准 Rust 回合直接运行。启用的 Cordis 插件和替换驱动按现有 profile 装配，获准的插件工具通过 `--allow-tool` 按名称授权。`agent/pre-step` 和 `llm/stream` 在需要时进入同一个共享 Node Worker。Rust 持有 v4 会话写句柄。

### 在主回合使用原版 pi-ai

在 `dshProfile.patches` 加入下面的补丁，替换服务地址和模型 ID。设置 `MY_MODEL_KEY` 后，用同一个 `--profile` 运行 `dshr.exe run` 或 `dshr.exe headless`。`agent-default-model` 选择模型，Node 24 从锁定的 DSH 安装运行 pi-ai。Rust 继续负责工具授权、派发和会话写入。显式 `--model ID` 使用现有的 DeepSeek API Key 路径。

```yaml
- id: llm-pi-ai
  config:
    providers:
      my-provider:
        displayName: My Provider
        api: openai-completions
        baseURL: https://models.example.com/v1
        apiKeyEnv: MY_MODEL_KEY
        models:
          - id: my-model
            contextWindow: 65536
            maxTokens: 4096
- id: agent-default-model
  config:
    provider: my-provider
    model: my-model
```

试用范围为标准文本和顶层工具调用。附件、自动压缩和委托子代理继续按各自模型路径支持的能力工作。

### 在主回合使用已有的 DeepSeek 账号登录

使用锁定版 DSH 已保存账号登录的 Home，将 `dshProfile.home` 指向该目录。在 Headless profile 的补丁中启用下列原包，再用 `--profile` 运行 `run` 或 `headless`。浏览器登录仍从 DSH 的账号界面完成。CLI 使用原包账号路由验证推理源并处理失效凭据。

```yaml
- id: credentials
  disabled: false
- id: authorization
  disabled: false
- id: deepseek-account
  disabled: false
- id: agent-default-model
  config:
    provider: deepseek-account
    model: deepseek-flash
```

模型 ID 以该账号的模型清单为准。标准文本和顶层工具已通过本机回环账号验证。

### 随模型请求发送会话日志

如需同步官方 DSH 已经上传的会话日志水位，在 `dshProfile.patches` 加入以下 YAML 补丁。需要锁定版 DSH profile。显式启用后，`dshr.exe` 会把会话的用户消息、模型输出和工具事件按批发送到当前配置的 DeepSeek Messages 地址。单个日志字段默认最多 8 MiB，可以用 `maxBytes` 调整。

```yaml
- id: session-log-deepseek
  config:
    enabled: true
```

中断后复用同一会话 ID 和目录即可从已确认的记录接续。设为 `enabled: false` 可停止发送并保留已有水位。

## Headless 脚本入口

`headless --json` 提供官方 Headless 的 JSON Lines 事件。首行 `session` 带新会话 ID，后续记录已提交的状态、文本、思考和工具事件，末行 `final` 带完整答复及终止原因。续跑要提供已存在的 ID 并使用同一工作区。参数放在任务之前。权限使用 DSHR 的 `--allow-tool`。

```powershell
$records = .\dshr.exe headless --data-dir $sessions --workspace $workspace --json -- '用一句话打招呼。'
$id = ($records[0] | ConvertFrom-Json).sessionId
$records
'继续上一轮。' | .\dshr.exe headless --data-dir $sessions --workspace $workspace --json --session-id $id -
```

`dshr run --json` 继续使用原有 DSHR 通知协议。

### 使用团队任务板

使用锁定 DSH profile。在 `dshProfile.patches` 加入下面的补丁，让新建根会话启用团队模式。已有会话沿用日志中记录的模式。

```yaml
- id: agent-team
  config:
    defaultEnabled: true
```

```powershell
.\dshr.exe headless --profile $profile --workspace $workspace --json `
  --allow-tool team_task_create --allow-tool team_task_list --allow-tool team_task_get --allow-tool team_task_update `
  -- '创建一个团队任务，然后列出任务。'
```

`$profile` 指向 DSHR JSON profile，其中 `dshInstall` 指向锁定安装，`dshProfile.name` 为 `headless`。用输出中的 `sessionId` 续跑。四个任务工具由 Node 原包执行，任务记录由 Rust 写入会话。当前入口面向根会话和原包的普通工具执行器。

### 记录会话反馈

对已存在的会话用 `dshr run` 执行 `/feedback`。需要锁定的 DSH 安装，命令无需 API Key。原包从当前 DSH Home 读取匿名 ID，反馈由所选持久化后端提交到会话日志。

默认在本地保存反馈。若希望 `/feedback` 同时向你指定的收集器报告本次反馈及截至该反馈的会话历史，在 `dshProfile.patches` 中加入下面的字面配置。将示例地址改为自己的完整 OTLP 日志地址。会话前缀含消息、工具事件及继承记录，上传使用当前 DSH Home 的匿名 ID。

`DSH_TELEMETRY_DISABLED` 有非空值时，所有反馈都只保存在本地。

```yaml
- id: session-telemetry-otel
  config:
    mode: FEEDBACK_ONLY
    exporter:
      url: http://127.0.0.1:4318/v1/logs
      compression: gzip
```

```powershell
.\dshr.exe run --data-dir $sessions --session demo --dsh-install $dsh -- '/feedback 已核对这次会话的读取结果。'
```

上面的会话 ID 对应示例中的 `demo`。使用 `--json` 可读取命令终态。`headless` 保持原版的一次性任务入口，斜杠文本会作为模型输入。

### 查看和修改会话目标

在已有会话中使用锁定原包的 `/goal`。支持查看、创建、`edit`、`pause`、`resume` 和 `clear`，命令无需 API Key。

```powershell
.\dshr.exe run --data-dir $sessions --session demo --dsh-install $dsh -- '/goal 核对工作区里的 README 示例。'
.\dshr.exe run --data-dir $sessions --session demo --dsh-install $dsh -- '/goal'
.\dshr.exe run --data-dir $sessions --session demo --dsh-install $dsh -- '/goal pause'
```

本入口提交目标状态后退出。`Activation` 表示本次进程中的激活状态，新进程从日志恢复目标时为 `disarmed`。带文件附件的目标命令由原版交互 runner 提供。

在 `headless` 中授予模型目标工具即可试用 Rust 自动续跑。下面的任务把自动轮数上限设为一轮。

```powershell
.\dshr.exe headless --data-dir $sessions --workspace $workspace --json `
  --allow-tool get_goal --allow-tool create_goal --allow-tool update_goal `
  -- '创建一个目标，最多自动续跑一轮。自动回合核对 17 加 25 的结果，完成后汇报。'
```

保留首行的 `sessionId`，可用 `--session-id` 打开同一会话。已激活的目标会在当前进程继续运行，按 Ctrl+C 可停止正在执行的自动回合并暂停目标。

### 计划模式

用包含 `dshProfile` 的 JSON 文件选择锁定版 Headless profile，把 `$dshHome` 设置为单独的试用目录。`demo` 使用上面已创建的会话。进入和手动退出计划模式无需调用模型。

```powershell
$dshHome = Join-Path $env:TEMP 'dshr-plan-preview-home'
$profile = Join-Path $env:TEMP 'dshr-plan-preview.json'
@{ dshProfile = @{ name = 'headless'; home = $dshHome } } |
  ConvertTo-Json | Set-Content -Encoding utf8 $profile
.\dshr.exe run --profile $profile --data-dir $sessions --session demo --dsh-install $dsh -- '/plan'
.\dshr.exe run --profile $profile --data-dir $sessions --session demo --dsh-install $dsh --workspace $workspace --allow-tool read -- '查看 README，给出修改计划。'
.\dshr.exe run --profile $profile --data-dir $sessions --session demo --dsh-install $dsh -- '/plan off'
```

也可以把任务写在 `/plan` 后面，同一次调用进入模式并开始回合。会话续跑按日志恢复模式，文件操作继续遵循会话权限。显式授权 `exit_plan_mode` 后，标准一次性 CLI 上的审阅请求会返回 `NO_PROVIDER`，计划状态会保留，可手动执行 `/plan off`。

### 会话权限

用 `--permission-mode read-only` 或 `--permission-mode workspace-write` 选择文件工具权限。会话重开会沿用记录的权限，也可接管官方写入的只读会话。已授权的 `write` 和 `edit` 会在只读模式返回文件权限错误。`--approval-policy never` 会拒绝扩大权限的请求。`ask` 可用 `--approval-stdio` 接入应答端。

`headless --add-dir DIR` 可为本次运行增加一个已有的绝对目录，参数可重复。授权 `read`、`write` 或 `edit` 后，文件工具可以访问这些目录，写入需要 `workspace-write` 或一次性批准。PowerShell 继续使用其 Windows 进程沙箱。恢复会话时重新提供目录参数，或在 `sandbox-policy.config.additionalWritableRoots` 配置需要重复使用的目录。配置覆盖了原版 Headless 表达式时，显式传入的目录也须列在该配置中。

```powershell
.\dshr.exe headless --profile $profile --workspace $workspace --permission-mode workspace-write `
  --add-dir $extraDirectory --allow-tool read --allow-tool write -- '在授予的额外目录中创建 demo.txt。'
```

通过 `dshProfile.patches` 加入以下 YAML 补丁，可用 `--profile` 加载并用 `--permission-mode work-reviewed` 显式选择。`presets` 替换 profile 的整组命名项。新会话默认采用 `defaultPreset`。动态 `auto` 和 `danger-full-access` 需要原版 DSH runner。

```yaml
- id: permission
  config:
    defaultPreset: review-only
    presets:
      review-only: { sandbox: read-only, approval: never }
      work-reviewed: { sandbox: workspace-write, approval: ask }
```

在 PowerShell 中运行以下命令可试用一次性批准。模型请求扩大文件权限时会显示目标和理由。按 **A** 批准这次调用，**D** 拒绝，**Esc** 撤回。会话随后仍使用原来的只读模式。

```powershell
.\dshr.exe run --data-dir $sessions --session approval-demo --workspace $workspace --permission-mode read-only --allow-tool write --approval-stdio -- '在当前工作区创建 approval-demo.txt，内容为 hello。需要写权限时发起审批。'
```

脚本可组合 `--approval-stdio --json`，保持 stdin 打开，并把任务作为命令行参数传入。收到 stdout 的 `approval_request` 行后，在 stdin 发送一行 JSON，`id` 采用该请求的 ID，`decision` 为 `allow-once`、`rejected` 或 `cancelled`。例如 `{"id":"<请求 ID>","decision":"allow-once"}`。命令在断开时保留文件，`--cancel-after-ms` 可限制整个回合和审批等待。

### 文件读后修改检查

在 `dshProfile.patches` 中启用下列补丁后，同一会话可以覆盖读过且版本匹配的文件，也可以新建文件。工具返回 `FS_NOT_OBSERVED` 或 `FS_STALE_VERSION` 时，先读取当前文件再重试。重开会话后重新读取目标。`--read-backend dsh` 与 `--mutation-backend dsh` 可分别切到原包工具，文件检查继续使用同一会话状态。

```yaml
- id: fs-observation-policy
  disabled: false
```

### 单次子代理委托

使用 DeepSeek API Key 和 `--allow-tool subagent` 启用 Rust 子代理。子代理在同一工作区内单独记录会话，只接收委托任务，继承父代理已授权的工具和文件权限，审批策略固定为 `never`。以下例子只需 `dshr.exe`。

```powershell
.\dshr.exe headless --data-dir $sessions --workspace $workspace --json --permission-mode read-only --allow-tool subagent --allow-tool read -- '用 subagent 委托一个单独任务，请它读取当前目录的 README.md 并概括第一节。等它完成后转述结果。'
```

Headless 会等待活跃子代理完成并把结果交给父代理。停止父调用会同时取消未完成的子任务。用 `--allow-tool subagent_fork` 可让子代理看到此前已结束的回合。先建立一轮上下文，再在同一会话委托。

```powershell
.\dshr.exe run --data-dir $sessions --session fork-demo --workspace $workspace -- '记住接下来要核对 README 里的安装步骤。'
.\dshr.exe headless --data-dir $sessions --session-id fork-demo --json --permission-mode read-only --allow-tool subagent_fork --allow-tool read -- '用 subagent_fork 委托基于前一轮约定做核对，收到结果后报告。'
```

Rust 支持一层委托。只授权 `subagent` 或 `subagent_fork` 时，新子任务按单次委托运行。启用 `send_message` 或 `interrupt_agent` 时，新子会话保存可续跑的模型路由和工具授权范围。可以在活动期间发送消息，也可以用同一父会话重启后继续。自定义路由与结构化输出可用原版 DSH runner。

有锁定 DSH profile 时，可在根会话额外授权 `list_agents` 和 `wait_agent`。列表沿用原版子代理树，已保存的可续跑成员可在重启后查看。`wait_agent` 能被 Rust 子任务的完成通知唤醒。默认等待 30 秒，可设为 10 秒到 1 小时。`Ctrl+C` 停止等待及当前回合。

```powershell
.\dshr.exe headless --profile $profile --workspace $workspace --allow-tool subagent `
  --allow-tool list_agents --allow-tool wait_agent -- '委托一个简短的检查任务，再等待完成通知。'
```

下面示例启用可续跑委托。后续使用同一工作区、profile 和父会话 ID，可继续用 `send_message` 联系同名子代理。

```powershell
.\dshr.exe headless --profile $profile --workspace $workspace --json `
  --allow-tool subagent --allow-tool list_agents --allow-tool send_message `
  -- '委托 reviewer 做一次简短的检查，然后给它发一条补充消息。'
```

如需只停子代理，在 `dshProfile.patches` 中为 `tool-subagent-control` 设置 `config.interrupt: true`，并授权 `interrupt_agent`。正在执行的子代理在输入检查点接收新消息。已确认但未领取的输入可在下一次续跑时继续处理。

标准前台工作流可加 `--allow-tool workflow`。需要锁定 DSH 安装和只读或工作区写入权限。脚本由原包执行，子会话由 Rust 创建，沿用已授权工具。支持文本结果及 `agent(prompt, {schema})` 结构化对象结果、取消和 v4 日志续跑。默认继承父模型和推理档位。脚本可用 `agent(prompt, { model: 'deepseek-v4-pro' })` 选择当前 DeepSeek API Key 提供方中的模型，也可传入 `llm-deepseek.models` 配置的模型 ID。模型变更后按选中模型和适配器解析推理档位、上下文窗口及输出上限。需要跨提供方运行子任务时使用官方 DSH 入口。

```powershell
.\dshr.exe headless --profile $profile --workspace $workspace --permission-mode read-only `
  --allow-tool workflow --allow-tool read -- '用前台 workflow 并行让两个子任务核对 README 的不同部分，再汇总。'
```

同时授权 `workflow` 和至少一个 `job_*` 工具可公开 `run_in_background`。如 profile 显式设置 `tool-workflow` 的 `enableRunInBackground: false`，工作流继续以前台模式运行。后台工作流与同一会话的 PowerShell 共用作业列表。要取得结果，在本次运行中通过 `job_output` 收集，或让 Agent 处理完成通知。CLI 退出时取消仍在运行的子任务并结算作业。

```powershell
.\dshr.exe headless --profile $profile --workspace $workspace --permission-mode read-only `
  --allow-tool workflow --allow-tool job_list --allow-tool job_output --allow-tool job_kill `
  -- '用后台 workflow 启动一个子任务，让它给出简短摘要，再用 job_output 等待并收集结果。'
```

### 使用 `run_code`

`--allow-tool run_code` 启用锁定版 Node PTC 的独立执行。模型调用 `run_code`，程序通过 SDK 调用其他显式授权的工具。可用的文本文件绑定为 `read`、`write`、`edit`。Rust 负责文件访问、工作区权限、取消和日志提交。已启用团队模式时，也可授权 `team_task_create`、`team_task_get`、`team_task_list` 或 `team_task_update`。

标准 `run_code` 和文本文件绑定由 Rust 提供工具声明及 SDK 提示。实际调用时才启动原包执行器。团队绑定和自定义 PTC 配置沿用启动时装配。可用 `--ptc-startup eager` 在同一会话切回启动时装配。

文件修改需要启动时授予 `workspace-write`。启用 `fs-observation-policy` 时，修改已有文件前需要先读取。程序请求提升权限会被拒绝。持久运行环境和其他内嵌工具组合继续验收。

```powershell
.\dshr.exe headless --dsh-install $dsh --workspace $workspace --permission-mode read-only `
  --allow-tool run_code -- '用 run_code 计算 17 + 25 并返回结果。'

.\dshr.exe headless --dsh-install $dsh --workspace $workspace --permission-mode read-only `
  --allow-tool run_code --allow-tool read -- '用 run_code 调用 tools.read 读取 README.md。'
```

### PowerShell 和后台作业

安装 PowerShell 7，并使用上面锁定的 DSH 安装。`--allow-tool pwsh` 启用 PowerShell。标准前台只读和工作区写入在没有 Node Worker 时使用 Rust。已启动 Worker 时复用原包。使用 `--shell-tool-backend rust` 可在已有 Worker 时选入 Rust，使用 `--shell-tool-backend dsh` 可切回原包工具。后台作业和自定义配置继续走原包工具。

原包工具默认由 Rust Windows Job 启动。需要切换 Job 后端时加 `--shell-job-backend dsh`，也可在 JSON profile 中设置 `plugins.subprocess` 为 `dsh`。

使用标准配置时，首次需要原包的前台调用会装配 PowerShell 插件。授权后台作业工具或使用自定义 PowerShell 配置时，CLI 会在启动时装配相关原包。

Rust 的前台工作区写入路径同时负责授权、受限启动和私有临时目录的清理。若临时根无法通过写入授权检查，默认使用原包 ACL。`--shell-acl-backend rust` 显式要求 Rust 检查临时根和私有临时目录，`--shell-acl-backend dsh` 可在同一会话切回原包 ACL。

启用 Rust ACL 且首次获准的标准前台调用为只读时，原包写入授权服务在该会话第一次获准写入时加载。首次获准调用为工作区写入时，直接使用标准写入装配路径。

```powershell
.\dshr.exe run --data-dir $sessions --session shell-demo --workspace $workspace --dsh-install $dsh --permission-mode read-only --allow-tool pwsh -- '使用 pwsh 执行 Write-Output hello。'
```

选用普通用户工作区。工作区根向 Everyone 或当前登录组授予写权限时，CLI 会拒绝启用该工具。使用 `--approval-stdio` 时，PowerShell 的审批请求显示具体命令、工作目录和目标模式。批准只应用于当前命令。

分别授权 `job_list`、`job_output` 和 `job_kill` 可在同一次 CLI 运行中查询、收集和取消后台作业。启用任一作业工具后，PowerShell 按 profile 启用后台执行和超时转后台。退出时会回收本次会话的活动作业。可以用 `history` 查看登记和结算事件。

```powershell
.\dshr.exe run --data-dir $sessions --session jobs-demo --workspace $workspace --dsh-install $dsh --permission-mode read-only --allow-tool pwsh --allow-tool job_list --allow-tool job_output --allow-tool job_kill -- '用后台 PowerShell 等待 2 秒并输出 hello，再用 job_output 收集输出。'
```

### MCP 工具和资源

在 `dshProfile.patches` 指定的 YAML 文件中，沿用 DSH 的顶层 MCP client 条目。以下是 Streamable HTTP 示例，替换为你配置的 MCP 服务。stdio 条目使用 `transport: stdio`、`command`、`args` 及可选 `cwd`。

```yaml
- insert:
    - id: local-mcp
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        transport: streamable-http
        serverName: sample
        url: http://127.0.0.1:8000/mcp
        reconnect: { enabled: false }
```

用 `--allow-tool mcp__sample__lookup` 授权服务公开的完整工具名。三个资源操作也分别授权，例如 `--allow-tool list_mcp_resources --allow-tool read_mcp_resource`。使用 JSON profile 启动，退出时会关闭本次 MCP 连接。资源工具可读取 profile 中已启用的 MCP 服务。

默认按 `auto` 选路。标准配置下，普通工具可使用多个 stdio 和 Streamable HTTP 服务。带资源授权时，单个服务使用协议 `2025-11-25`、关闭自动重连、使用默认资源配置并显式设置 `failOnStartupError: true`，即可走 Rust。该设置表示启动失败时终止本次运行。其他资源配置继续用锁定原包。需回退时，Rust 在公布工具前关闭已打开的连接和 stdio 子进程。可用 `--mcp-backend dsh` 在同一会话切回原包。

```powershell
.\dshr.exe headless --profile $profile --workspace $workspace `
  --allow-tool mcp__sample__lookup -- '用已配置的 MCP 工具执行一次查询。'
```

JSON profile 的 `plugins.mcp-client` 和 `--mcp-backend` 可切换后端，命令行优先。`rust` 强制用 Rust，`dsh` 可在同一会话切回原包。声明需要旧版任务执行的工具会按原包规则在本地拒绝。工具调用开始后由选定的后端结算。

配置标准 stdio 服务时，设置 `transport: stdio`、`reconnect: { enabled: false }`，将 `command` 指向 Windows `.exe` 绝对路径，`cwd` 如有设置也使用绝对路径。按需填写字面 `args`、`env`。默认先尝试 `server/discover`，旧服务会在新进程使用 `initialize`。带动态工具目录或需要原包协商的服务会切换到原包。依赖脚本启动器或 PATH 的命令继续使用原包。`--mcp-backend rust` 直接使用旧版 `initialize`，`--mcp-backend dsh` 直接使用原包。

加 `--reasoning-effort low` 试用思考模式，也可选 `off`、`high` 或 `max`。普通 CLI 配置默认 `off`。显式使用 DSH profile 时，可用 `agent-default-model` 选择默认模型和思考档位，或用 `--model` 和 `--reasoning-effort` 覆盖。未指定档位时，同一模型续跑会沿用已保存的显式档位，再使用 `llm-deepseek` 的默认值。会话日志保留用于工具回填和续跑的推理数据与同模型签名，默认文本输出只显示最终可见内容。

通过 `--profile` 选择含 `dshProfile` 的 JSON profile 时，已启用的 `system-prompt` 生成身份、persona 和已授权文件工具提示。目录变化会更新运行上下文。续跑本版创建的会话时，可以更换模型、修改 persona 或关闭系统提示。导入的官方和旧版会话继续使用原有提示。

续跑锁定版 DSH 历史时，Rust 使用已提交的压缩摘要和有效系统提示。默认模型能力下，`deepseek-flash` 保留后续提示在历史中的位置，`deepseek-v4-pro` 使用最新有效提示。

在同一个 Flash 会话中新增工具授权时，可以继续使用原有请求前缀。例如，先用 `--allow-tool working_directory` 开始对话，再加入 `--allow-tool read`。移除工具或修改工具定义时，CLI 会重新生成当前的工具声明。是否命中缓存由模型服务决定。

```powershell
$profile = Join-Path $env:TEMP 'dshr-headless-profile.json'
@{ dataDir = $sessions; dshInstall = $dsh; dshProfile = @{ name = 'headless' } } |
    ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $profile -Encoding utf8
.\dshr.exe run --profile $profile --session profile-demo --workspace $workspace --reasoning-effort off -- '请用一句话描述当前工作目录。'
.\dshr.exe history --data-dir $sessions --session profile-demo
```

可以对已用 DSH 初始化的可信 profile 查看和修改可编辑字段。两个操作均需要锁定版 DSH 与 Node。读取结果中的 `settings` 按 `ns` 查找，秘密字段只返回是否已配置。提交编辑后使用返回的实际配置，或重新读取后继续编辑。

```powershell
$view = .\dshr.exe profile --dsh-install $dsh --profile headless --settings | ConvertFrom-Json
$model = $view.settings | Where-Object ns -eq 'llm-deepseek'
$edit = Join-Path $env:TEMP 'dshr-settings-edit.json'
@{ namespace = $model.ns; revision = $model.revision; operations = @(
    @{ op = 'set'; path = @('maxTokens'); value = 1024 }
) } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $edit -Encoding utf8
.\dshr.exe profile --dsh-install $dsh --profile headless --edit-settings $edit
```

`unset` 按原包规则将普通字段恢复为继承值，或清除数组中的指定元素。`SETTINGS_CONFLICT` 表示需要重新读取并检查新配置。`--dsh-home` 可选择其他 DSH Home，`--patch` 可叠加覆盖层。原包编辑器会拒绝被更高层配置遮盖的修改。

### 管理已安装插件

模型可以在根会话中使用 `plugin_manager`。先在已初始化的 DSH profile 补丁里将 `tool-plugin-manager` 设为 `disabled: false`，再在 `run` 或 `headless` 加上 `--allow-tool plugin_manager --approval-stdio`。每次调用都会显示实际 profile 路径和操作参数，批准只对该次调用生效。直接管理命令如下。

`--plugins` 列出运行时插件和精确的 `entryId`，`--bundles` 列出配置和安装可用的 Bundle。用 `--set-plugin ENTRY enabled|disabled` 修改一个插件，或用 `--set-bundle NAME enabled|disabled` 修改已安装 Bundle 的启用状态。两个操作都修改选定的 DSH profile，请用初始化后的试用 profile 运行示例。

```powershell
$admin = @('profile', '--dsh-install', $dsh, '--dsh-home', $dshHome, '--profile', 'headless')
$view = .\dshr.exe @admin --plugins | ConvertFrom-Json
$title = $view.plugins | Where-Object patchId -eq 'session-title-llm'
.\dshr.exe @admin --set-plugin $title.entryId disabled
.\dshr.exe @admin --bundles
```

`restart-required` 表示状态已保存，由下一次装配应用。`applied` 表示原包已应用修改。`overridden` 表示状态已保存，实际运行仍受更高层补丁控制。受保护或无法定位的条目返回原包错误码。

安装可使用 `--install-bundle SPEC`。注册表安装的第三方 Bundle 可用 `--update-bundle NAME VERSION` 升级到指定的更高版本，也可用 `--remove-bundle NAME` 卸载。命令使用选定 profile 的注册表和 `pnpm`，请在 `PATH` 上提供 `pnpm`，并确认 Bundle 来源可信。未启用 HMR 的 profile 若返回 `stop-profile`，先用 `--set-bundle NAME disabled` 保存停用状态，结束仍在使用该 profile 的会话，再运行卸载命令。失败时 JSON 中的 `error.code` 给出原包错误码。若原包执行了恢复，`restore` 记录旧版本的恢复结果。

显式 DSH profile 会生成临时会话标题。启用 `session-title-llm` 时，首轮可按需用原包生成模型标题，主请求结束时会取消仍未完成的标题请求。关闭模型标题可在 `session-title-llm` 条目中设 `disabled: true`。手动改名可固定标题，显式刷新可再次使用该 profile 的标题提供方。

```powershell
.\dshr.exe title --profile $profile --session profile-demo --rename '试用会话'
.\dshr.exe title --profile $profile --session profile-demo --refresh
```

DeepSeek 限流和部分临时错误由 Rust 自动重试，默认最多重试 5 次。`Ctrl+C` 可停止等待。可见文本已输出时，随后的错误会结束回合，详情可从 `history` 查看。使用 DSH profile 时，可在 `llm-deepseek.config.retryPolicy` 中覆盖策略，或在 profile 中禁用 `llm-retry`。

DeepSeek 会话达到上下文压力阈值时会发起额外的摘要请求，并保留系统提示、最近输入和工具调用配对。换模型时如需压缩，默认先用旧模型生成摘要，再提交新路由。标准存量图片可由 Rust 按目标模型计量，其他图片使用锁定原包。`history` 可查看压缩检查点和摘要用量。一般文件附件继续验收。

使用 DSH profile 时，可设置 `compaction-basic.config.auto: false` 关闭自动压缩，或用 `thresholdRatio`、`headroomTokens`、`retainTokens` 和 `modelPolicies` 调整策略。对已有空闲会话可执行 `compact`，或将 `/compact` 作为 `run` 的输入。关闭自动压缩后仍可使用手动命令。

自动压缩达到阈值或服务端报上下文溢出时，Rust 先裁剪长工具结果。裁剪保留文本头尾和其他内容块，完整输出仍可从 `history` 读取。裁剪后低于阈值时可直接发出普通请求。用 DSH profile 中的 `tool-result-pruner` 调整字符预算，或设 `disabled: true` 关闭这一层。

```powershell
.\dshr.exe compact --data-dir $sessions --session demo
.\dshr.exe history --data-dir $sessions --session demo
```

加 `--workspace-instructions` 可启用工作区指令，已启用该条目的 DSH profile 会自动加载。指令来源包括 DSH Home、Agents Home 及带项目根标记的目录链。常见的 UTF-8 `AGENTS.md`、`CLAUDE.md` 和本地覆盖文件由 Rust 读取，正文随请求发送给模型并保存在会话中。预算需要裁剪或同一步收到多个文件工具结果时，默认走锁定原包，使用 `--dsh-install $dsh` 或 profile 提供原包。也可用 `--instructions-backend dsh` 显式切回原包，用 `--instructions-backend rust` 只运行原生路径。通过 profile 关闭时，在 `agent-instructions` 条目内设 `disabled: true`。

加 `--allow-tool skill` 可加载文件技能。将 `.md` 或 `<名称>/SKILL.md` 放在项目的 `.dsh/skills` 或 `.agents/skills` 下，也可用 DSH Home、Agents Home 及 profile 中的自定义技能根。模型先看到摘要，再按名称加载正文，直接输入 `/名称` 遵循技能的用户调用权限。标准文件技能使用 Rust，可独立于 Node 和 DSH 安装运行。加 `--skill-backend dsh --dsh-install $dsh` 可在同一会话使用锁定原包。遇到需要原包解析的 YAML 或同一目录下的重名技能时，自动选择会使用原包。`--skill-backend rust` 要求全程 Rust。

新图片用 `--attach-image` 选择 PNG、JPEG、WebP 或 GIF。标准 PNG、JPEG 和 WebP 由 Rust 完整验证并保留源字节。GIF、带需要处理的元数据、超出规范化目标或使用自定义附件配置的输入由锁定版 DSH 原包接纳。原包路径可用 `--dsh-install $dsh`，也可加 `--image-ingest dsh` 显式选择。`deepseek-flash` 接收内联图片。重启或切到官方 Headless 时沿用会话 ID 和同一个 DSH Home。会话日志保留附件引用，归一化对象在该 Home 的 `attachments/v1/objects`。

续跑时，标准配置下无需缩放、转码或读取原包缓存变体的 PNG、JPEG 和 WebP 默认由 Rust 验证并发送，可省略 DSH 安装。其他图片会按需使用锁定原包。加 `--image-projection dsh --dsh-install $dsh` 可切回原包，加 `--image-projection rust` 强制使用 Rust 投影及计价。

用 `--image-transport files` 试用 DeepSeek Files API。首次发送时上传图片，后续回合和重启可复用同一个 `file_id`。锁定版 DSH 与 DSHR 共用 DSH Home 中的缓存。未指定时使用内联图片，也可显式用 `--image-transport inline`。上传失败时会按现有内联限额回退。

图片数量或字节数超出请求预算时，Rust 按时间顺序将最早的图片替换成占位文本，再发出请求。原始附件和消息保存在本地，`history` 可查看 `image/offload` 事件。设置 `image-offload.disabled: true` 可禁用新的卸载决定，超限会在发出模型请求前报错。

```powershell
.\dshr.exe run --data-dir $sessions --session image-demo --workspace $workspace --model deepseek-flash --attach-image '.\sample.png' -- '描述这张图片。'
```

模型可以用 `read_image` 读取工作区中的图片。将 `sample.png` 放在 `$workspace`，用 `--allow-tool read_image` 授权。标准图片由 Rust 读取、入库并内联发送。需要归一化时可加 `--dsh-install $dsh` 让锁定原包处理已授权读取的字节。

```powershell
.\dshr.exe run --data-dir $sessions --session image-tool-demo --workspace $workspace --model deepseek-flash --allow-tool read_image -- '用 read_image 读取 sample.png 并描述主要颜色。'
```

`projections` 读取同一历史中的标题、工作目录和待办快照，并返回它覆盖的最后一个事件序号。用 `--persistence dsh` 可以对照原包。同一会话开始新回合时，上一回合的待办清空。

`query` 接受 JSON Lines，也可用 `--request FILE` 读取请求文件。标准配置下，Rust 可以列出会话、按元数据筛选、读标题和读取完整会话当前可见的消息，无需 Node 或 DSH 安装。

```powershell
'{"op":"readSurface","args":["demo"]}' | .\dshr.exe query --data-dir $sessions
```

提供 `--dsh-install $dsh` 后，事件窗口、关系查询和需补恢复事件的历史会按需使用锁定原包，整个 `query` 进程复用同一原包实例。用 `--query-backend dsh` 显式切回原包，用 `--query-backend rust` 固定 Rust，需原包的请求返回 `SESSION_QUERY_ORIGINAL_REQUIRED`。

默认关闭全文索引。需要调用 `searchSessions` 或 `searchEvents` 时，通过 `dshProfile.patches` 将以下补丁加到所用 profile，并在 `query` 传入 `--profile`。保留同一个 `query` 进程才能使用原包返回的分页游标。

```yaml
- id: session-query-sqlite
  config:
    path: ":memory:"
    openAt: first-search
```

加 `--allow-tool write --allow-tool edit` 即可授予写入和编辑，范围是会话的初始工作区。标准配置默认用 Rust，可加 `--mutation-backend dsh --dsh-install $dsh` 在同一数据目录切回原包。`apply_patch` 和启用文件观察策略的写入仍待兼容验收。

使用 `--allow-tool working_directory` 可查询工作目录或切换到初始工作区内的目录。标准配置使用 Rust，后续文件工具沿用新的工作目录，重启后从同一份会话历史恢复。加 `--working-directory-backend dsh --dsh-install $dsh` 可在同一会话切回原包。定制工具依赖时默认使用原包。

`--allow-tool todo_write` 在标准配置下启用 Rust 待办。加 `--todo-backend dsh --dsh-install $dsh` 可以对照原包并继续使用同一会话。Node 在首次需要获授权的原包工具时启动。使用原包的技能、文件工具及待办共用这个进程，各组按需加载。

传入 `--allow-tool web_search` 或 `--allow-tool web_fetch` 可搜索及抓取网页。使用 `--dsh-install $dsh` 或在 `--profile` 里指定 `dshInstall`。标准 Headless 配置使用辅助 Messages 搜索与直接 HTTP 抓取，可用 profile 的 `web` 条目配置提供方。Web 桥接支持字面配置和当前启动环境中的 API Key。Rust 在辅助搜索发出前记入会话审计。

默认 `--web-fetch-backend auto`。单独授权 `web_fetch` 且使用标准直连 HTTP 配置时，Rust 直接返回纯文本并转换常见 HTML。表格可包含嵌套表格和代码块，原版需要保留列表等单元格布局时，Rust 输出等效的 HTML 表格。带隐藏内容的这类表格、超出深度或输出预算的页面和其他超出原生处理边界的结构，继续由锁定 Node 转换器处理已收到的正文。可用 `--web-fetch-backend dsh` 在同一会话切回原包，或用 `--web-fetch-backend rust` 要求使用标准 Rust 直连配置。

```powershell
.\dshr.exe run --data-dir $sessions --dsh-install $dsh --allow-tool web_fetch `
  -- '抓取 https://example.com 并概括正文。'
```

显式 DSH Headless profile 默认在连续出现相同工具及参数时发出提醒。标准阈值为 3、5、8，下一步模型能读取带来源的提醒。使用 profile 补丁中的 `id: repeat-tool-reminder` 可调整 `thresholds`、`include`、`exclude` 或设 `disabled: true`。

标准 Headless profile 通过 `spill-policy.maxInlineTokens` 限制工具文本在模型上下文中的大小。超限时保留头尾，并写出可由同一会话的 `read` 或 `grep` 回读的完整结果。可通过 `spill-local.root` 与原包共用显式目录。

## 在官方 Headless 继续会话

在 Rust 回合结束后导出独立 v4 会话。命令保留原有会话 ID、工作区和编码，源目录保持只读。较早的 DSHR 会话缺少 Headless 所需的系统消息头时，导出会在副本中补上。目标目录须位于源目录之外且尚未创建。带有继承、子会话或 agent preset 的历史仍待兼容验收。

以下示例沿用上文中的 `$sessions`、`$dsh`、会话 `demo` 和当前 PowerShell 的 `DEEPSEEK_API_KEY`。官方 CLI 续写导出副本，Rust 随后从同一副本读取结果。

```powershell
$copy = Join-Path $env:TEMP ('dshr-headless-copy-' + [Guid]::NewGuid().ToString('N'))
$exportJson = .\dshr.exe export-headless --data-dir $sessions --session demo --output-data-dir $copy
if ($LASTEXITCODE -ne 0) { throw '会话导出失败' }
$export = ($exportJson -join [Environment]::NewLine) | ConvertFrom-Json
$compression = if ($export.path.EndsWith('.zstd')) { 'zstd' } else { 'none' }
$patch = "$copy.patch.yml"
$overrides = @(
    @{ id = 'session-persistence-jsonl'; config = @{ root = $export.dataDir; compression = $compression } }
    @{ id = 'llm-deepseek'; config = @{ thinking = 'disabled'; reasoningEffort = 'off' } }
)
[IO.File]::WriteAllText($patch, (ConvertTo-Json -InputObject $overrides -Depth 5))
$official = (Resolve-Path -LiteralPath (Join-Path $dsh 'node_modules\@deepseek-ai\dsh\lib\bin.js')).Path
Push-Location -LiteralPath $export.cwd
try {
    node.exe $official --profile headless --patch $patch --session-id demo '接着上一个回合继续。'
    if ($LASTEXITCODE -ne 0) { throw '官方 Headless 续跑失败' }
} finally {
    Pop-Location
}
.\dshr.exe history --data-dir $copy --session demo
```

从思考模式切换时，补丁中的 `thinking` 设为 `enabled`，`reasoningEffort` 设为原会话使用的 `low`、`high` 或 `max`，并沿用同一模型以保留签名。

`dshr-rg.exe` 来自 `@vscode/ripgrep-win32-x64@1.18.0`，实际版本为 `ripgrep 15.0.0`。许可证见 `RIPGREP-LICENSE.txt`。
语言标记数据、工作区指令格式、系统提示、PowerShell 工具声明、重复调用提醒和工具结果溢写文案沿用锁定版 DSH 包。MIT 许可证见 `DSH-CODE-LANGUAGE-LICENSE.txt`。
写入和编辑的 Rust diff 对照 jsdiff `9.0.0`，许可证见 `JSDIFF-LICENSE.txt`。
Rust HTML 转换参考 Turndown 和 collapse-whitespace 的规则，许可证见 `WEB-MARKDOWN-LICENSE.txt`。
