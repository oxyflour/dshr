# M0 Windows 性能对照

2026-12-05 · Windows x64 M0 收尾。[本次发布校验](evidence/m0.5/m0-closeout.json) · [R-83 发布校验](evidence/m0.5/windows-preview.json) · [验收清单](../plan/m0-native-inventory.md) · [试用说明](../../tools/m0.5/windows-preview/README.md)

官方对照固定 DSH Headless `0.2.2-rc.5`，对应 `dsh-v0.2.2-rc.5` 与提交 `9c2670d3bce5275e0d1610272958121af87787bb`。各版本使用对应试用 ZIP 解包后的 `dshr.exe`。处理器为 Intel Core i7-8700，系统为 Windows x64 `10.0.26200`。模型和响应来自本机合成夹具。进程树从启动前计量至完全退出，整程耗时包含会话写盘。真实 DeepSeek 验收按 P-01 单列。[运行规格](../spec/0001-runtime-and-compatibility.md)

## M0 收尾构建复测

在同一 Windows x64 主机上对照收尾 ZIP 解包版及锁定官方 Headless。每种场景先预热 2 对，再交替采 7 对。每对通过相同的本机 Messages SSE 夹具，核对模型可见结果及双方日志，另由锁定原包读回每种场景的 14 份日志。千轮场景从 6,001 条种子事件恢复，共处理 33 次请求和 32 次短读。

| 工作负载 | 官方整程 P50／P95 | 收尾构建整程 P50／P95 | 官方 → 收尾构建峰值提交量 P50 |
| --- | ---: | ---: | ---: |
| 无工具冷启动，已初始化官方 profile | 7,155／7,649 ms | 256／363 ms | 368.1 → 6.9 MiB |
| 从 1,000 轮历史恢复，再执行 32 次短读 | 10,388／11,166 ms | 1,764／2,383 ms | 455.9 → 26.5 MiB |

两种工作负载下收尾构建都未启动 Node Worker，Rust↔Node IPC 为零。真实 DeepSeek Flash 两轮续跑沿用 R-83 验收证据。收尾 ZIP 用本机固定 Messages SSE 回包复测适配器。[冷启动样本](evidence/m0.5/m0-closeout-cold.json) · [千轮样本](evidence/m0.5/m0-closeout-read-chain.json) · [R-83 真实模型](evidence/m0.5/r83-preview-text-live.json)

千轮场景另将 R-83 与收尾构建直接配对，预热 2 对后采 21 对。两版的 33 次模型请求 JSON 逐对一致，42 份日志由锁定原包读回。同批整程 P50 为 1,732 → 1,791 ms，P95 为 2,867 → 2,422 ms。按每对计算，收尾构建减去 R-83 的耗时差中位数为 −64 ms。[R-83 与收尾构建配对样本](evidence/m0.5/m0-closeout-r83-read-chain.json)

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_ORIGINAL_LOG_READBACK = '1'
$env:DSHR_BENCH_PAUSE_MS = '125'
$env:DSHR_BENCH_PRIOR_TURNS = '1000'
$env:DSHR_BENCH_READ_BACKEND = 'rust'
node tools/m0.2/cli-bench.mjs $dsh $cli 7 messages initialized text > target/m0-closeout/cold.json
node tools/m0.2/cli-bench.mjs $dsh $cli 7 messages resume read-chain > target/m0-closeout/read-chain.json
$env:DSHR_BENCH_CONTROL_CLI = (Resolve-Path target/m0-closeout/r83-baseline/dshr.exe).Path
node tools/m0.2/cli-bench.mjs $dsh $cli 21 messages resume read-chain > target/m0-closeout/r83-paired-read-chain.json
$env:DSHR_BENCH_CONTROL_CLI = $null
```

## M0 Windows x64 整程对照

用 R-83 解包版和锁定官方 Headless `0.2.2-rc.5` 在同一台 Windows x64、i7-8700 主机配对。每种场景预热 2 对，再交替采 7 对。计时包含 CLI 启动、模型回包、历史写入和退出。模型使用固定回环 Messages 响应，两边对照可见结果，并由锁定原包读回本轮日志。

| 工作负载 | 官方整程 P50／P95 | M0 整程 P50／P95 | 峰值提交量中位数 |
| --- | ---: | ---: | ---: |
| 无工具冷启动，已初始化官方 profile | 7,668／8,229 ms | 239／357 ms | 366.5 → 6.9 MiB |
| 从 1,000 轮历史恢复，再执行 32 次短读 | 10,191／10,543 ms | 1,396／1,483 ms | 455.8 → 26.7 MiB |
| 抓取并投影三页复杂 HTML 表格 | 7,978／8,099 ms | 316／442 ms | 401.1 → 7.6 MiB |

冷启动和千轮分别读回 14 份日志。千轮用同一 6,001 条事件的 Zstandard 历史，逐次校验 33 次模型请求、32 次工具调用及对应结果。以上 Rust 样本均为零兼容 Worker。真实 DeepSeek Flash 的独立验证覆盖流式文字和跨进程续跑。[冷启动](evidence/m0.5/r83-m0-cold-official.json) · [千轮历史](evidence/m0.5/r83-m0-read-chain-official.json) · [复杂 HTML](evidence/m0.5/r83-web-complex-official-ab.json) · [真实模型](evidence/m0.5/r83-preview-text-live.json)

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_ORIGINAL_LOG_READBACK = '1'
$env:DSHR_BENCH_PAUSE_MS = '125'
$env:DSHR_BENCH_PRIOR_TURNS = '1000'
$env:DSHR_BENCH_READ_BACKEND = 'rust'
node tools/m0.2/cli-bench.mjs $dsh $r83Cli 7 messages initialized text > target/r83-m0-cold-official.json
node tools/m0.2/cli-bench.mjs $dsh $r83Cli 7 messages resume read-chain > target/r83-m0-read-chain-official.json
```

## R-83 复杂表格原生转换

在同一 Windows x64 主机对照 R-82 与 R-83 两个解包版。两种 HTML 输入各预热 2 对后交替采 11 对。每对使用同一页面、固定回环模型及相同的文件、搜索、MCP 和前台 PowerShell 工具调用。逐对校验声明、系统提示、工具结果和官方 v4 读回。[混合任务原始样本](evidence/m0.5/r83-web-complex-mixed-ab.json)

| 场景 | R-82 整程 P50／P95 | R-83 整程 P50／P95 | `web_fetch` P50 | R-82 → R-83 兼容 Worker |
| --- | ---: | ---: | ---: | ---: |
| 嵌套表格与列表 | 1,285／1,418 ms | 966／1,307 ms | 211 → 3 ms | 1 → 0 |
| 简单表格 | 970／1,275 ms | 1,052／1,370 ms | 4 → 4 ms | 0 → 0 |

复杂场景进程树峰值提交量中位数为 99.9 → 46.3 MiB。同一会话以默认 Rust、显式 Node、默认 Rust 跑三次，逐次核对既有事件前缀、模型可见结果、元数据及每页一次 GET。保留 HTML 时含隐藏内容、深度超限等场景仍由原包转换。[解包验证](evidence/m0.5/r83-web-complex-package.json) · [回退验证](evidence/m0.5/r83-web-fallback-regression.json)

简单表格交换起始顺序复测 11 对，两版整程 P50 为 993 → 930 ms，方向和首轮相反。两轮 `web_fetch` 均在 3–6 ms，均未启动兼容 Worker。[交换顺序样本](evidence/m0.5/r83-web-simple-reversed-ab.json)

三页复杂表格用同一官方 Headless `0.2.2-rc.5` 和 R-83 配对测试。两端拿到同样的工具声明、三条模型可见工具结果和元数据，原包读回双方持久化日志。预热 2 对后交替采 7 对，使用固定回环模型和 HTTP 响应。[官方配对样本](evidence/m0.5/r83-web-complex-official-ab.json)

| 路径 | 整程 P50／P95 | 首个模型请求 P50／P95 | 峰值提交量中位数 |
| --- | ---: | ---: | ---: |
| 官方 Headless | 7,978／8,099 ms | 7,535／7,714 ms | 401.1 MiB |
| R-83 默认 Rust | 316／442 ms | 227／347 ms | 7.6 MiB |

```powershell
$env:DSHR_HTML_GENERATED = '1'
node tools/m0.5/web-markdown-oracle.mjs $dsh target/r83-complex-table-oracle.json
cargo run --offline --locked --release -p dshr-agent-core --example web-markdown-conformance -- target/r83-complex-table-oracle.json
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_WEB = '1'
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_MIXED_CASES = 'codingTableChain,codingComplexTableChain'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r83Cli target/r83-web-complex-mixed-ab.json 11 $r82Cli
node tools/m0.5/web-interop.mjs $dsh $r83Cli target/r83-web-complex-official-ab.json --http-complex-tables-bench 7
```

## R-82 PTC 标准文件绑定按需装配

用同一 Windows x64 解包版的默认选路与 `--ptc-startup eager` 配对。两种工作负载均预热 2 对后采 11 对，使用同一工作区、相同 profile 和固定回环模型。逐对核对工具声明、系统提示、原包 v4 读回。调用用例还核对并行读、写、改、读回的派发顺序、程序结果及文件字节。[同构建原始样本](evidence/m0.5/r82-ptc-startup-package-ab.json)

| 工作负载与选路 | 整程 P50／P95 | 首模型请求 P50／P95 | 进程树峰值提交量中位数 |
| --- | ---: | ---: | ---: |
| 已授权、未调用，原包装配 | 1,375／2,773 ms | 1,312／1,923 ms | 161.4 MiB |
| 已授权、未调用，默认按需 | 106／174 ms | 82／143 ms | 7.6 MiB |
| 实际调用，原包装配 | 2,154／2,536 ms | 1,330／1,525 ms | 268.1 MiB |
| 实际调用，默认按需 | 1,435／1,821 ms | 135／197 ms | 220.1 MiB |

未调用样本的默认路径均未启动兼容 Worker。实际调用包含一次按需装配，派发到结果提交中位数由 735 ms 变为 1,236 ms。整程中位数缩短 33%，首模型请求提前。八种文件授权组合的声明和提示一致。定制读取上限由原包发表，同一会话在两种选路之间切换后保持既有日志，两次同回合调用共享 Worker。

另用同一只读并行、写入、编辑和读回程序对照官方 Headless `0.2.2-rc.5`。预热 2 对后交替测 7 对，输出和文件字节一致。附带验证文件权限、取消、原包续跑和团队调用。表中计时包含 CLI 启动及本机回环模型响应。[官方配对与权限验证](evidence/m0.5/r82-ptc-files-official-ab.json) · [团队回归](evidence/m0.5/r82-ptc-team-regression.json)

| 路径 | 整程 P50／P95 | 首模型请求 P50／P95 | 进程树峰值提交量中位数 |
| --- | ---: | ---: | ---: |
| 官方 Headless | 7,745／8,082 ms | 6,986／7,257 ms | 461.3 MiB |
| R-82 默认 | 1,433／1,537 ms | 80／172 ms | 219.6 MiB |

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
node tools/m0.5/ptc-headless.mjs $dsh $r82Cli target/r82-ptc-startup-package-ab.json 11 file-startup-ab
node tools/m0.5/ptc-headless.mjs $dsh $r82Cli target/r82-ptc-files-official-ab.json 7 files
node tools/m0.5/ptc-headless.mjs $dsh $r82Cli target/r82-ptc-team-regression.json 0 team
```

## R-82 混合任务中的复杂 HTML

在同一 R-82 解包版上测 9 组文件、Web、MCP 和 PowerShell 混合任务，替换回环 HTML 为标准表格或带嵌套表格和列表的输入。标准表格整程 P50／P95 为 1,017／1,282 ms，`web_fetch` P50 为 4 ms，启动兼容 Worker 的中位数为零。复杂表格整程为 1,364／1,635 ms，`web_fetch` P50 为 215 ms，启动兼容 Worker 的中位数为一。保存锁定原版的 Markdown 对照，用于验证候选的复杂单元格输出。[解包数据](evidence/m0.5/r83-web-complex-baseline.json) · [Markdown 对照](evidence/m0.5/r83-web-complex-oracle.json)

## R-81 MCP 资源默认选路

在 Windows x64 用同一个 R-81 解包版对照默认路径和 `--mcp-backend dsh`。模型与 MCP 使用固定回环响应，预热 2 对后交替测 11 对。逐对校验工具声明、系统提示、模型可见输出和锁定原版 v4 日志读回。四组 Rust 样本均为零兼容 Worker，缓存场景在两条路径上均执行一次远程读取。[同构建原始样本](evidence/m0.5/r81-mcp-resource-package-ab.json)

| 场景 | Node 原包整程 P50／P95 | 默认 Rust 整程 P50／P95 |
| --- | ---: | ---: |
| 资源已授权，调用两次普通工具 | 651／762 ms | 164／315 ms |
| 自动分页及文本读取 | 697／968 ms | 180／259 ms |
| 显式游标、模板及二进制遮蔽 | 758／794 ms | 177／255 ms |
| 两次读取同一缓存 URI | 666／808 ms | 116／250 ms |

这些样本中，Node 路径的进程树峰值提交量中位数为 101.1–101.2 MiB，Rust 为 8.0–8.1 MiB。

另以官方 Headless `0.2.2-rc.5` 对比 R-81 默认选路。用同一 HTTP 服务连续执行普通调用、资源全量和显式分页、模板、读取及普通工具拒绝，核对所选工具声明、模型可见结果和官方历史。预热 2 对后交替测 7 对。指标包含 CLI 启动，回环响应固定。[官方配对样本](evidence/m0.5/r81-mcp-resource-official-ab.json)

| 路径 | 整程 P50／P95 | 首模型请求 P50／P95 | 峰值提交量中位数 |
| --- | ---: | ---: | ---: |
| 官方 Headless | 7,800／7,947 ms | 7,382／7,522 ms | 437.0 MiB |
| R-81 默认 Rust | 253／374 ms | 168／310 ms | 8.1 MiB |

兼容夹具额外核对 stdio 和 HTTP SSE 响应、缓存更新通知、服务拒绝、授权边界、取消、子进程退出和同一 profile 的会话回退。现代协议、保留启动容错语义、重连、自定义工具依赖和多服务组继续通过锁定原包。[解包验收](evidence/m0.5/r81-mcp-resource-package.json)

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_MCP_STARTUP = '1'
$env:DSHR_BENCH_MIXED_CASES = 'mcpResourceGrant,mcpResources,mcpResourceFull,mcpResourceCache'
$env:DSHR_BENCH_AUTO_MCP_LABEL = 'candidate'
$env:DSHR_BENCH_ORIGINAL_MCP_LABEL = 'control'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r81Cli target/r81-mcp-resource-package-ab.json 11 $r81Cli
node tools/m0.5/mcp-interop.mjs $dsh $r81Cli target/r81-mcp-resource-official-ab.json --official-resource-ab 7
```

## PTC 文件绑定启动分段

诊断构建用 `run_code` 依次完成并行读、写、改和读回。锁定原包验证文件字节、授权拒绝、取消和 v4 历史读回。预热后采 11 次 Rust 样本，模型服务使用固定回环响应。[诊断构建与原始样本](evidence/m0.5/r82-ptc-startup-phases.json)

| 阶段 | P50／P95 |
| --- | ---: |
| 首个模型请求 | 1,264／1,502 ms |
| PTC 宿主打开 | 1,170／1,281 ms |
| 其中连接 Worker | 76／111 ms |
| 其中 Node 包导入 | 1,016／1,074 ms |
| 其中插件装配 | 16／27 ms |
| 其中绑定与执行器准备 | 49／79 ms |
| 打开后的工具描述 | 13／16 ms |
| 根工具派发到结果提交 | 617／662 ms |

首请求前耗时集中在导入。候选从标准文件绑定的工具声明与提示入手，用完整请求核对等价性，并分别测有无实际 `run_code` 调用的整程。

```powershell
$env:DSHR_BENCH_PTC_STARTUP = '1'
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
node tools/m0.5/ptc-headless.mjs $dsh $diagnosticCli target/r82-ptc-startup-phases.json 11 files
```

## R-80 剩余热点与 Rust MCP 资源对照

在同一 R-80 解包版上采 11 组。文件、Web、MCP 和 PowerShell 链不变，HTML 表格内容分别使用简单表格和包含列表与嵌套表格的输入。MCP 另测同样两次 `echo` 在资源授权前后的配置，以及两步资源分页和读取。夹具响应在本机回环完成。各用例验证工具调用及原版 v4 读回。[分段原始样本](evidence/m0.5/r81-mixed-hotspots.json)

| R-80 场景 | 整程 P50／P95 | Node Worker | 测得的主要本地阶段 |
| --- | ---: | ---: | --- |
| 简单表格混合链 | 958／3,056 ms | 0 | `web_fetch` 3 ms |
| 嵌套表格混合链 | 1,441／4,173 ms | 1 | `web_fetch` 211 ms，后续 PowerShell 复用 Worker 的装配 108 ms |
| MCP 两次 `echo` | 163／394 ms | 0 | 首个模型请求 127 ms |
| 相同 MCP `echo`，额外授权资源 | 632／862 ms | 1 | MCP 启动 467 ms |
| MCP 自动分页和读取 | 665／1,139 ms | 1 | MCP 启动 440 ms，其中导入客户端插件 227 ms |

复杂 HTML 链的本机服务处理累计 P50 小于 1 ms。MCP 资源授权的附加时间主要在首个模型请求前。另用 `run_code` 并行读两文件，再写、改和读回。7 对中，官方与 R-80 整程 P50／P95 为 7,893／16,771 ms 和 1,965／2,274 ms，峰值提交内存中位数为 460.2 和 267.9 MiB。首个模型请求 P50 为 7,221 和 1,351 ms，从 `run_code` 派发到结果提交为 511 和 561 ms。R-80 使用一个 Node Worker，文件调用由官方 v4 日志读回。PTC 启动是下一项需分解的成本，当前程序由原版 JS 执行，文本文件访问已在 Rust。[PTC 双端样本](evidence/m0.5/r81-ptc-files-phases.json)

同一开发二进制对照显式 Rust 资源路径与锁定 Node 原包。每个场景预热 2 对后交替采 11 对。核对相同工具声明、系统提示、资源返回文本和官方历史读回。Rust 路径 33 次均没有启动 Node Worker。[候选原始样本](evidence/m0.5/r81-native-resource-ab.json)

| Streamable HTTP 场景 | Node 原包整程 P50／P95 | Rust 候选整程 P50／P95 |
| --- | ---: | ---: |
| 资源已授权，调用两次普通工具 | 625／792 ms | 145／277 ms |
| 自动分页及文本读取 | 610／818 ms | 143／236 ms |
| 显式游标、模板及二进制脱敏 | 680／803 ms | 122／230 ms |

在同一 URI 连续读取两次、结果带 `ttlMs: 60000` 的探针里，锁定原包实际发出一次读取并保留同响应的扩展字段。Rust 候选读两次，类型化结果丢失扩展字段。默认使用 Node 原包。切换默认前须对照缓存和扩展字段、权限及取消、stdio 和同会话回退。[原包探针](evidence/m0.5/r81-resource-cache-dsh.json) · [Rust 探针](evidence/m0.5/r81-resource-cache-native.json)

```powershell
$env:DSHR_BENCH_MIXED_CASES = 'mcpResourceGrant,mcpResources,mcpResourceFull'
$env:DSHR_BENCH_NATIVE_MCP_LABEL = 'candidate'
$env:DSHR_BENCH_ORIGINAL_MCP_LABEL = 'control'
$env:DSHR_BENCH_MCP_STARTUP = '1'
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
node tools/m0.5/mixed-tool-costs.mjs $dsh $candidate target/r81-native-resource-ab.json 11 $candidate
```

## R-80 标准前台 PowerShell 写入

Windows x64 解包版默认使用 Rust 执行标准前台写入。同一机器、同一工作区和固定回环模型，分别以锁定官方 CLI、R-80 原包工具回退和 R-80 默认处理四次 `workspace-write` 调用。预热 2 组后交替采 7 组，核对文件内容、工具输出、元数据及官方 v4 读回。[解包原始样本](evidence/m0.5/r80-pwsh-native-write-package-ab.json)

| 路径 | 整程 P50／P95 | 首次工具往返 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 Headless `0.2.2-rc.5` | 10,849／11,253 ms | 841 ms | 511.9 MiB |
| R-80 原包工具回退 | 2,596／3,037 ms | 847 ms | 96.1 MiB |
| R-80 默认 Rust | 2,274／2,551 ms | 523 ms | 42.8 MiB |

R-80 默认在 7 组均快于原包工具回退，P50 缩短 12.4%，首次工具往返缩短 38.3%，Worker 由每次一个降到零。相对官方，整程 P50 缩短 79%。同一解包版通过工作区边界、私有临时目录、取消后清理、一次批准及在同一会话切回原包验证。真实 Flash 纯文本续跑单独验收。[行为对照](evidence/m0.5/r80-pwsh-native-write-package.json) · [真实模型](evidence/m0.5/r80-preview-text-live.json) · [发布校验](evidence/m0.5/windows-preview.json)

```powershell
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r80Cli
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_NATIVE_ACL = '1'
$env:DSHR_TEST_NATIVE_ACL_DEFAULT = '1'
$env:DSHR_BENCH_NATIVE_PWSH_WRITE = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r80-pwsh-native-write-package-ab.json 7 workspace-write
```

## 前台 PowerShell 写入的 Rust 候选

用同一个 Windows release 构建对照原有选路和 Rust 候选，再与锁定官方 Headless 对照。每组包含四次相同的前台 `workspace-write` 调用和固定回环模型。预热 2 组，交替采 11 组。首次由候选在新工作区建立授权。三路均核对实际文件内容、工具结果、元数据和官方 v4 读回。[逐组样本](evidence/m0.5/r80-pwsh-native-write-triples.json)

| 路径 | 整程 P50／P95 | 首次工具往返 P50 | 峰值提交内存中位数 | Node Worker |
| --- | ---: | ---: | ---: | ---: |
| 官方 Headless | 10,788／11,150 ms | 836 ms | 510.8 MiB | — |
| 同构建原有选路 | 2,583／2,922 ms | 871 ms | 95.9 MiB | 1 |
| 同构建 Rust 候选 | 2,150／2,461 ms | 506 ms | 42.9 MiB | 0 |

候选在 11 组均缩短整程，配对节省中位数为 397 ms。相对同构建原有选路，整程 P50 缩短 17%，首次工具往返缩短 42%，峰值提交内存中位数降低 55%。两条混合路径的首个模型请求 P50 为 83 和 87 ms。主要收益出现在首个获准工具调用处。[逐组样本](evidence/m0.5/r80-pwsh-native-write-triples.json)

## R-79 前台 PowerShell 工作区写入

锁定官方 DSH `0.2.2-rc.5` 和 R-79 Windows x64 解包版在相同工作区执行四次 `workspace-write` 调用。使用固定回环模型。预热 2 组后交替采 11 组，三路均对照实际文件内容、工具结果和元数据，并由官方读回全部 v4 会话。R-79 的显式回退保留 Rust CLI 和 Job，使用锁定原包 ACL 运行器。[逐组样本](evidence/m0.5/r79-pwsh-write-official-ab.json)

| 路径 | 整程 P50／P95 | 首次／后续工具往返 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 Headless | 10,747／11,041 ms | 828／808 ms | 511.3 MiB |
| R-79 显式原包 ACL 运行器 | 3,388／3,555 ms | 1,045／713 ms | 128.2 MiB |
| R-79 默认 Rust ACL 运行器 | 2,587／2,809 ms | 848／514 ms | 96.1 MiB |

R-79 默认在 11 组均快于官方整程。P50 缩短 76%，首次模型请求 P50 为 7,263 → 83 ms。R-79 两种 ACL 运行器均在第一次获准调用时装配一个 Node Worker，默认路径的装配 P50／P95 为 296／396 ms，其中导入插件的 P50 为 193 ms。冷启动差异主要发生在首个模型请求前。工作区写入的下一候选应测量去掉 Node 装配后的整程收益，并计入 Rust 自己完成授权和临时目录生命周期的成本。[逐组样本](evidence/m0.5/r79-pwsh-write-official-ab.json) · [实施顺序](../plan/m0-native-migration.md#r-78-后的实施顺序)

```powershell
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r79Cli
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_NATIVE_ACL = '1'
$env:DSHR_TEST_NATIVE_ACL_DEFAULT = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r79-pwsh-write-official-ab.json 11 workspace-write
```

## R-78 插件管理审批

同一解包版使用脚本模型，交替比较是否披露管理工具。预热 2 对后采 5 对，整程 P50 为未披露 50.9 ms、披露但未调用 49.1 ms。两组全程均为零 Node Worker。未授权、无审批端、拒绝及审批中取消均未启动管理 Worker。[原始样本](evidence/m0.5/r78-plugin-manager-package.json)

一个获批列表用例耗时 11.97 秒。一个获批停用和随后被拒绝的启用用例耗时 12.76 秒，只启动一个 Node Worker。两次耗时均包含管理 profile 装配、原包运行和退出，属于兼容用例的单次记录。同一原包对照了分页及重启后的停用状态。[解包验证](evidence/m0.5/r78-plugin-manager-package.json)

默认 Rust DeepSeek 用固定回包按 R-77 → R-78 做两轮各 11 对。两版模型请求逐字节一致，44 份 v4 日志由锁定原包读回，均为零 Node Worker。第一轮整程 P50／P95 为 243／307 → 143／379 ms。交换先后顺序后为 216／386 → 218／357 ms。两轮尾延迟变化方向相反。[首次配对](evidence/m0.5/r78-native-parity.json) · [换序](evidence/m0.5/r78-native-parity-reversed.json) · [真实 Flash 续跑](evidence/m0.5/r78-preview-text-live.json)

## R-77 DeepSeek 账号主回合

用合成账号和固定回环服务对照同一账户模型、一次目录工具和两次 Messages 请求。两端各使用独立的临时 Home 和新会话，本组由官方启动时初始化其 Headless profile。2 对预热后交换顺序采 11 对，所有样本核对账号请求头、同一模型预算、工具回填、用量和原版 v4 日志。每次 R-77 启动一个 Node 模型 Worker。[原始样本](evidence/m0.5/r77-account-package.json)

| 路径 | 整程 P50／P95 | 首次 Messages 请求 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 7,539／7,857 ms | 7,378 ms | 388.3 MiB |
| R-77 | 643／884 ms | 568 ms | 117.0 MiB |

R-77 在 11 对中均更快。验证还覆盖 401 删除被拒令牌并保留无关凭据、推理源不匹配及退出账号时零请求、取消关流，以及官方与 R-77 双向续跑。[原始样本](evidence/m0.5/r77-account-package.json)

先在计时外初始化双方的 Headless profile，再独立预热 2 对、采 7 对。官方与 R-77 的整程 P50／P95 为 7,677／7,849 ms 和 644／769 ms，首个 Messages 请求 P50 为 7,527 ms 和 565 ms，峰值提交内存中位数为 388.5 MiB 和 116.5 MiB。预初始化后主要差异仍出现在首个 Messages 请求前，R-77 在 7 对中均更快。[预初始化样本](evidence/m0.5/r77-account-initialized.json)

默认原生 DeepSeek 另在 R-76 和 R-77 间交替采 11 对无工具短文本，模型请求逐字节一致，22 份日志由原包读回，Node Worker 均为零。两版整程 P50／P95 为 101／262 ms 和 88／279 ms。真实 `deepseek-flash` 通过 API Key 路径完成两个独立进程的纯文本流与会话续跑。账号路由的验证采用回环合成账号。[API Key 回归](evidence/m0.5/r77-native-parity.json) · [真实 Flash](evidence/m0.5/r77-preview-text-live.json) · [pi-ai 回归](evidence/m0.5/r77-pi-ai-regression.json)

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
node tools/m0.5/deepseek-account-cli-interop.mjs $dsh $r77Cli target/r77-account-package.json 11
$env:DSHR_BENCH_INITIALIZED_PROFILE = '1'
node tools/m0.5/deepseek-account-cli-interop.mjs $dsh $r77Cli target/r77-account-initialized.json 7
Remove-Item Env:DSHR_BENCH_INITIALIZED_PROFILE
```

## R-76 pi-ai 主回合

同一显式 pi-ai 路由使用固定本机 OpenAI Completions 回包，先执行一次 `working_directory`，再将工具结果回填给模型。官方运行完整 Headless profile，R-76 为原包适配器启动一个 Node Worker。两端均核对模型路由、输出上限、工具结果、用量和锁定原包读回。预热 2 对后交换顺序采 11 对，计时从进程启动到退出。[原始样本](evidence/m0.5/r76-pi-ai-package.json)

| 路径 | 整程 P50 | 整程 P95 |
| --- | ---: | ---: |
| 官方 DSH Headless | 7,773 ms | 8,268 ms |
| R-76 | 986 ms | 1,224 ms |

11 对中 R-76 整程均缩短。测试另检查缺少凭据时没有 HTTP 请求，配置原包本地凭据服务后可完成相同任务，取消时模型连接关闭，两边均可接管并继续对方的 v4 日志。计时覆盖这条功能路径的 CLI 装配、两次模型请求和写入。[解包对照](evidence/m0.5/r76-pi-ai-package.json)

默认原生 DeepSeek 路径用 R-75 与 R-76 同机交替采 11 对无工具冷启动。两边固定模型请求逐字节一致，22 份日志由锁定原包读回，Worker 均为零。R-75 与 R-76 的整程 P50／P95 分别为 225／373 ms 和 195／371 ms。新版也通过真实 Flash 的两轮流式文本和重启续跑，含真实模型等待约 851 和 639 ms。[默认路径回归](evidence/m0.5/r76-native-parity.json) · [真实模型验收](evidence/m0.5/r76-preview-text-live.json)

```powershell
node tools/m0.5/pi-ai-cli-interop.mjs $dsh $r76Cli target/r76-pi-ai-package.json 11
```

## R-75 千轮续跑与真实模型验收

同一解包版与锁定官方版先对照无工具冷启动。两边各从空会话目录完成一次等价的固定 Messages 往返和日志写入，官方使用已初始化的完整 Headless profile。预热 2 对后交替采 11 对，22 份日志由锁定原包读回。官方与 R-75 的整程 P50／P95 分别为 **7,506／7,701 ms** 和 **91／290 ms**，峰值提交内存中位数为 **366.5 → 6.9 MiB**。R-75 的 11 次整程均缩短，Worker 和插件 IPC 均为零。[冷启动原始样本](evidence/m0.5/r75-cold-official.json)

R-75 解包版和锁定版 DSH Headless 从相同的 1,000 轮、6,001 条事件恢复会话，各完成 32 次短文件读取和 33 次固定 Messages 请求。预热 2 对后交替采 11 对，组内跑次间隔 125 ms。两边核对已有历史、工具调用及结果，22 份日志由锁定原包读回。以下耗时含启动、模型往返、会话写入及退出。[官方对照原始样本](evidence/m0.5/r75-read-chain-official.json)

| 路径 | 整程 P50／P95 | 首请求 P50 | 第一个至最后一个模型请求间隔 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: | ---: |
| 官方 DSH Headless | 10,570／11,313 ms | 7,552 ms | 2,788 ms | 455.8 MiB |
| R-75 | 1,125／1,507 ms | 158 ms | 904 ms | 26.7 MiB |

11 对整程均缩短。R-75 的 Node Worker 和跨进程插件 IPC 在每次运行均为零。首请求出现在会话恢复、装配和准备首个模型请求之后。请求间隔覆盖进程内已开始的连续回合步骤。[官方对照原始样本](evidence/m0.5/r75-read-chain-official.json)

另用同源码开启 `agent-phase-timings` 的诊断构建与解包版配对 11 次。每次 33 个请求逐字节一致，22 份日志由原包读回。下表为每次运行各阶段的累计耗时中位数。子阶段计时可能包含在父阶段内。[诊断原始样本](evidence/m0.5/r75-read-chain-phases.json)

| 阶段 | 次数 | 累计 P50 |
| --- | ---: | ---: |
| HTTP POST | 33 | 806.7 ms |
| 其中夹具读取请求体 | 33 | 335.4 ms |
| 其中夹具解析并验证请求 | 33 | 206.7 ms |
| 会话提交 | 99 | 187.0 ms |
| 其中日志同步 | 99 | 178.0 ms |
| 可见历史投影 | 33 | 22.5 ms |
| 会话打开 | 1 | 22.2 ms |
| 请求 JSON 编码 | 33 | 16.0 ms |
| SSE 解码 | 35 次读取 | 1.0 ms |

本机 HTTP 往返耗时包含夹具读取和校验。同步写盘是目前占比最高的可明确归因本地步骤，现行 99 个同步边界继续用于工具执行前、结算和恢复。恢复、请求编码和 SSE 在这组任务中占比较小。按当前证据结束这一轮性能剖析，默认选路沿用 R-75。[诊断原始样本](evidence/m0.5/r75-read-chain-phases.json)

对同一解包版执行真实 `deepseek-flash` 纯文本验收。第一轮记住合成验证码，第二轮由另一个进程重开并返回验证码。两轮的可见文本分别由 2 和 9 段流式通知拼成，锁定原包读回两轮全部 16 个事件。两次进程耗时约 601 和 1,090 ms，含真实服务等待。运行在空工作区、空 `PATH`、无工具授权的配置中。[真实模型报告](evidence/m0.5/r75-preview-text-live.json) · [复现脚本](../../tools/m0.5/preview-text-live.mjs) · [发布校验](evidence/m0.5/windows-preview.json)

复现时 `$dsh` 为锁定安装目录，`$r75Cli` 为试用 ZIP 内的 CLI，`$deepSeekEnv` 为本机 API Key 环境文件。前两项请求固定回环模型。

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_ORIGINAL_LOG_READBACK = '1'
$env:DSHR_BENCH_PAUSE_MS = '125'
$env:DSHR_BENCH_PRIOR_TURNS = '1000'
$env:DSHR_BENCH_READ_BACKEND = 'rust'
node tools/m0.2/cli-bench.mjs $dsh $r75Cli 11 messages initialized text > target/r75-cold-official.json
node tools/m0.2/cli-bench.mjs $dsh $r75Cli 11 messages resume read-chain > target/r75-read-chain-official.json
cargo build --release --offline --locked -p dshr-agent-core --features agent-phase-timings
$diag = (Resolve-Path target/release/dshr.exe).Path
$env:DSHR_BENCH_CONTROL_CLI = $r75Cli
$env:DSHR_BENCH_EXACT_BODY = '1'
$env:DSHR_BENCH_AGENT_PHASES = '1'
node tools/m0.2/cli-bench.mjs $dsh $diag 11 messages resume read-chain > target/r75-read-chain-phases.json
Remove-Item Env:DSHR_BENCH_CONTROL_CLI,Env:DSHR_BENCH_EXACT_BODY,Env:DSHR_BENCH_AGENT_PHASES
node tools/m0.5/preview-text-live.mjs $dsh $r75Cli $deepSeekEnv target/r75-preview-text-live.json
```

## R-75 HTML 表格

官方 DSH Headless 和 R-75 分别抓取三个合成页面，覆盖带表头的表格、无表头且含跨度属性的表格、空单元格与内联代码。两端用相同本机模型和网页响应，核对工具声明、模型收到的 Markdown、会话元数据和官方 v4 读回。预热 2 对后交替采 11 对。R-75 在空 `PATH` 下运行，零 Node Worker。整程计入 CLI 启动、工具装配和持久化。[原始样本](evidence/m0.5/r75-web-table-official-ab.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 |
| --- | ---: | ---: |
| 官方 DSH Headless | 7,947／8,555 ms | 400.4 MiB |
| R-75 | 251／508 ms | 7.7 MiB |

R-74 和 R-75 的混合链使用同一表格、工具声明及结果。预热 2 对后交替采 21 对，调用 `glob → grep → read → web_fetch → MCP → pwsh`。R-75 在 20 对中缩短整程，配对节省中位数 366 ms。省去表格转换的 Node Worker 后，后续 PowerShell 也走 Rust。[混合链原始样本](evidence/m0.5/r75-web-table-mixed-ab.json)

| 路径 | 整程 P50／P95 | `web_fetch`／`pwsh` P50 | 峰值提交内存中位数 | Node Worker |
| --- | ---: | ---: | ---: | ---: |
| R-74 | 1,326／1,534 ms | 210／786 ms | 100.0 MiB | 1 |
| R-75 | 959／1,262 ms | 6／696 ms | 46.1 MiB | 0 |

普通 HTML 的同一轮整程 P50／P95 为 956／1,282 → 1,038／1,324 ms，`web_fetch` P50 均为 4 ms。对该场景交换起始顺序、另采 21 对后，整程 P50／P95 为 1,001／1,404 → 1,001／1,393 ms。两轮均为零 Worker，本次复测未确认整程回归。[换序样本](evidence/m0.5/r75-web-table-plain-reversed.json)

## R-74 标准只读前台 PowerShell

锁定官方 Headless 与 R-74 运行四次相同的只读 PowerShell 调用。两端使用本机固定模型回包，逐条核对工具结果、元数据和官方 v4 读回。预热 2 组后交替采 11 组。[解包版原始样本](evidence/m0.5/r74-pwsh-official-ab.json)

| 路径 | 整程 P50／P95 | 首条工具往返 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 11,277／11,578 ms | 974 ms | 513.8 MiB |
| R-74 原包工具及 ACL，Rust Job | 3,902／4,044 ms | 1,171 ms | 130.6 MiB |
| R-74 默认 Rust | 2,840／3,122 ms | 642 ms | 45.6 MiB |

同一 R-74 解包版再对照默认选路和显式 `--shell-tool-backend dsh`。预热 2 对并交替采 21 对，逐对核对模型收到的工具声明、系统提示和结果。以下对照用于衡量本批选路的影响。[同构建原始样本](evidence/m0.5/r74-pwsh-auto-ab.json)

| 场景 | 整程 P50／P95，显式原包 → 默认 | 峰值提交内存中位数 | Node Worker |
| --- | ---: | ---: | ---: |
| 两次标准 PowerShell | 1,769／2,058 → 1,441／1,606 ms | 87.4 → 45.5 MiB | 1 → 0 |
| 原包读文件后两次 PowerShell | 1,892／2,142 → 1,801／2,168 ms | 89.1 → 89.2 MiB | 1 → 1 |
| 授权 PowerShell，未调用 | 108／263 → 110／316 ms | 7.6 → 7.6 MiB | 0 → 0 |

纯 PowerShell 的 21 对样本均缩短，逐对节省中位数 285 ms。已有 Worker 时默认复用原包。复用和闲置组的两端均走相同的工具路径，尾延迟差值待更多样本归因。解包行为覆盖文件拒绝、审批返回、输出溢写、超时、取消及进程回收。[行为证据](evidence/m0.5/r74-pwsh-package-proof.json) · [后台作业回归](evidence/m0.5/r74-pwsh-jobs-regression.json)

### R-74 文件、Web、MCP 与 PowerShell 混合链

同一 R-74 解包版运行 `glob → grep → read → web_fetch → MCP → pwsh`。分别以普通 HTML 和含一个表格的 HTML 为 Web 输入。每种输入预热 2 次，交替采 9 次，核对工具声明、固定的结果内容和官方 v4 读回。[分段原始样本](evidence/m0.5/r74-mixed-coding-phases.json)

| Web 输入 | 整程 P50／P95 | `web_fetch`／`pwsh` P50 | 峰值提交内存中位数 | Node Worker |
| --- | ---: | ---: | ---: | ---: |
| 普通 HTML | 1,039／1,198 ms | 6／698 ms | 46.1 MiB | 0 |
| 含表格 HTML | 1,507／1,735 ms | 255／944 ms | 100.2 MiB | 1 |

含表格时，Web 转换启动原包 Worker，PowerShell 随后复用该 Worker。该组 PowerShell 连接 P50 低于 0.1 ms，原包装配 P50 为 233 ms。其余文件、搜索及 MCP 各阶段 P50 均在 35 ms 以内。下一步用同一表格输入对照原包与 Rust 候选，核对 Markdown 及复杂页面回退。[迁移计划](../plan/m0-native-migration.md#r-72-后的性能迁移计划)

## R-73 `run_code` 文本文件调用

模型发出一次 `run_code`。程序并行读取两个文件，再创建、编辑、读回，并把结构化结果返回模型。每次核对模型工具声明、结果文本、文件字节和官方 v4 日志读回。两端使用相同本机固定回包，预热 2 对后交替采 21 对。从 CLI 启动计时到写盘和退出。[解包版原始样本](evidence/m0.5/r73-ptc-files-official.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 | 进程树 CPU 时间中位数 | 累计启动进程数中位数 |
| --- | ---: | ---: | ---: | ---: |
| 官方 DSH `0.2.2-rc.5` Headless | 7,855／8,129 ms | 461.6 MiB | 7,141 ms | 5 |
| R-73 | 1,987／2,278 ms | 267.8 MiB | 1,812 ms | 6 |

21 对样本中 R-73 的整程均更短，P50 降低约 75%，峰值提交内存中位数降低约 42%。该对照包含完整的 CLI 启动和装配差异。R-73 仍执行 Node 原包的 PTC 脚本和文件工具接口，Rust 负责文件访问和会话提交。[运行时规格](../spec/0001-runtime-and-compatibility.md) · [团队 PTC 回归](evidence/m0.5/r73-ptc-team-regression.json) · [普通文件工具回归](evidence/m0.5/r73-mutation-regression.json)

### R-73 前台 PowerShell 分段基线

同一解包版用固定本机模型运行三种配置。每种配置预热 2 次，采 11 次。验证模型声明、工具结果及官方会话读回。复用组先调用原包 `read`，再调用 PowerShell。[原始样本](evidence/m0.5/r73-shell-phase-baseline.json)

| 场景 | 整程 P50／P95 | Node 装配 P50／P95 | Node Worker 数中位数 |
| --- | ---: | ---: | ---: |
| 直接用 PowerShell | 1,725／2,097 ms | 197／329 ms | 1 |
| 复用原包 `read` 的 Worker | 1,832／1,956 ms | 61／220 ms | 1 |
| 授权 PowerShell，未调用 | 109／322 ms | 无调用 | 0 |

直接调用时，首次和后续固定 PowerShell 往返的 P50 分别为 884 和 666 ms。装配中连接和插件导入 P50 分别为 78 和 100 ms，`tool-pwsh` 自身的导入约 12 ms，声明生成约 3 ms。插件导入并行，单包耗时存在重叠。首批原生候选应覆盖完整的标准只读前台调用，使纯 PowerShell 会话可以跳过 Worker 装配。[迁移计划](../plan/m0-native-migration.md#r-72-后的性能迁移计划)

## R-72 工作流自定义子模型

前台 `workflow` 依次调用三个子任务，分别省略模型、显式选同一模型和选目录中的另一模型。两端使用相同本机固定回包，核对选中的模型、推理档位、输出上限、v4 上下文窗口和工作流返回值。计时从进程启动到写盘和退出，预热 2 对后交替采 11 对。[解包版原始样本](evidence/m0.5/r72-workflow-model-official.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 |
| --- | ---: | ---: |
| 官方 DSH `0.2.2-rc.5` Headless | 8,039／8,653 ms | 523.5 MiB |
| R-72 | 2,084／2,194 ms | 272.4 MiB |

该对照包含完整 CLI 启动和工具装配。Node 原包解释工作流，Rust 负责发出实际模型请求、取消及写入。独立行为用例覆盖后台等待、显式停止和未注册提供方的失败结算。[解包验收](evidence/m0.5/r72-workflow-model-official.json)

## R-71 Headless 额外写入目录

每次冷启动后，固定本机模型通过标准 `write` 向两个 `--add-dir` 目录分别写入同一文本。一条使用相对路径并创建父目录，另一条使用绝对路径。两端都核对文件字节、工具结果和原包日志读回。从进程启动到写盘退出计时，预热 2 对后交替采 11 对。R-71 的样本均为零 Node Worker。[解包原始样本](evidence/m0.5/r71-writable-roots-official.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 |
| --- | ---: | ---: |
| 官方 DSH `0.2.2-rc.5` Headless | 7,289／8,054 ms | 397.5 MiB |
| R-71 默认 Rust | 140／440 ms | 7.6 MiB |

单独的行为对照覆盖原生和原包文件工具、只读、一次性批准、相对路径、目录联接、恢复时撤回启动授权和 PowerShell 的独立进程边界。[行为及样本](evidence/m0.5/r71-writable-roots-official.json)

## R-70 双 stdio MCP 默认选路

在同一 R-70 解包版上，对照锁定 Node 原包和默认 Rust，调用两个标准 stdio 服务。固定本机模型发出三次工具调用，核对声明、系统提示、结果、锁定原包读回和两组服务的进程退出。两轮各预热 2 对并交替采 21 对，交换起始顺序。原包路径启动 1 个兼容 Worker，Rust 路径启动 0 个。旧协议的探测进程先退出，再启动该服务的旧版握手进程。[第一轮](evidence/m0.5/r70-dual-stdio-auto-ab.json) · [交换顺序](evidence/m0.5/r70-dual-stdio-auto-ab-reversed.json)

| 样本 | 整程 P50／P95 | 首次模型请求 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 首轮，原包 → 默认 Rust | 965／1,507 → 693／919 ms | 695 → 515 ms | 183.5 → 133.2 MiB |
| 换序，原包 → 默认 Rust | 891／1,139 → 705／1,269 ms | 697 → 610 ms | 183.5 → 133.2 MiB |
| 官方 Headless → R-70 | 8,156／9,175 → 767／977 ms | 7,766 → 602 ms | 530.2 → 133.1 MiB |

同包 P50 在两轮分别减少 272 和 186 ms，P95 分别减少 588 ms 和增加 130 ms。官方对照另预热 2 对并交替采 11 对，包含完整 Headless 与按需装配的差异。自动选路验收还覆盖启动失败、动态目录回退、取消及历史接续。[官方样本](evidence/m0.5/r70-dual-stdio-official-ab.json) · [行为证据](evidence/m0.5/r70-dual-stdio-package-proof.json)

## R-69 后台工作流

两端在只读模式运行同一 `workflow` 脚本，启动一个后台子任务。父会话调用 `job_list` 后等待 `job_output`，并再次读取以确认结果只消费一次。相同的本机模型响应、工具声明、采集结果和原包日志读回均经核对。预热 2 对后交替采 11 对，R-69 在 11 对中整程均更短。Node 保留工作流脚本和作业注册表，Rust 负责父子会话、取消和日志。结果包含完整 CLI 装配差异。[解包版原始样本](evidence/m0.5/r69-workflow-background-official.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 | 累计启动进程数中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 8,634／9,588 ms | 507.6 MiB | 5 |
| R-69 | 1,947／2,348 ms | 232.1 MiB | 7 |

单独的阻塞用例让子模型始终不发回响应。R-69 在 1.774 秒内取消子请求、提交父子终态并退出。官方已写入父 `turn/end`，在 24 秒独立看门狗期限内未报告终态。[退出原始记录](evidence/m0.5/r69-workflow-background-official.json)

## R-69 千轮续跑的短读后端对照

从同一份 1,000 轮历史执行 32 次短读和 33 次固定本机模型请求。结果由同一 R-69 解包版分别使用原包 `read` 和 Rust `read` 得出。预热 2 对后交替采 21 对，全部模型请求逐字节一致，42 份日志由锁定版持久化读回。[同构建原始样本](evidence/m0.5/r70-r69-read-chain-paired.json)

| 后端 | 整程 P50／P95 | 前两个模型请求的间隔 P50 | 后 31 个间隔的每次运行中位数再取 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: | ---: |
| 原包 `read` | 1,882／2,240 ms | 237.0 ms | 28.1 ms | 63.7 MiB |
| Rust `read` | 1,563／2,059 ms | 38.4 ms | 27.4 ms | 26.7 MiB |

同源码诊断构建的 9 对中，累计工具执行 P50 为 316.1 → 30.9 ms，会话提交为 198.1 → 191.9 ms。按整体收益优先比较还会冷启 Worker 的配置。R-69 的双 stdio MCP 默认 Node 对显式 Rust 的首次模型请求 P50 为 759 → 297 ms，整程为 1,047 → 477 ms。自动探测与整组回退另外验证。[诊断分段](evidence/m0.5/r70-r69-read-chain-phases.json) · [双 stdio 基线](evidence/m0.5/r70-dual-stdio-baseline.json)

## R-68 前台 PowerShell 只读装配

R-67 同逻辑诊断构建在复用 Worker 时的插件导入 P50 为 143 ms。逐包时间从请求到模块可用，期间同时解析和加载其他模块。锁定的 Windows 沙箱链直接选择 ACL 运行器。R-68 在首次只读调用时延后导入原包写入授权服务，由原包继续提供工具执行和沙箱路径规范化。工作区写入优先的会话直接装配原包授权服务。[导入样本](evidence/m0.5/r68-shell-import-baseline.json) · [解包权限验证](evidence/m0.5/r68-read-only-sandbox-package-proof.json)

使用相同本机模型和固定请求，对照 R-67 同逻辑诊断构建与最终解包的 R-68。预热 2 对后交换顺序采 21 对，逐条核对模型可见的工具声明、系统提示、工具结果、原包读回和 Worker 数。下表是整程及首次 PowerShell 调用的 P50／P95。[最终原始样本](evidence/m0.5/r68-read-only-sandbox-reversed-ab.json)

| 场景 | R-67 整程 → R-68 整程 | R-67 首条 PowerShell → R-68 首条 PowerShell |
| --- | ---: | ---: |
| 直接调用 PowerShell | 1,799／1,924 → 1,736／1,900 ms | 998／1,094 → 910／1,027 ms |
| 先调用原包 `read` | 2,054／2,315 → 1,827／2,066 ms | 858／1,204 → 760／939 ms |

两组首条 PowerShell 在 21 对中均有 19 对缩短，配对节省中位数为 91 和 98 ms。装配 P50 为 296 → 204 ms 和 159 → 63 ms。15 对的初始候选整程 P50 也在两组缩短，P95 受慢样本影响增加。闲置授权的 21 对均为零 Worker，配对差值中位数为 +1.0 ms，整程 P50／P95 为 103／317 → 106／362 ms。闲置尾延迟需要更多样本归因。[初始样本](evidence/m0.5/r68-native-read-ab.json) · [换序样本](evidence/m0.5/r68-read-only-sandbox-reversed-ab.json)

同机与锁定官方 Headless 对照四次前台只读调用，预热 2 组后采 11 组。同包显式 Node ACL 与默认 Rust ACL 同时验证。三路工具结果、元数据和官方日志读回一致。[官方原始样本](evidence/m0.5/r68-read-only-sandbox-official-ab.json)

| 路径 | 整程 P50／P95 | 第一条工具结果 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 11,528／12,536 ms | 983 ms | 514.3 MiB |
| R-68 原包 ACL | 3,990／4,222 ms | 1,195 ms | 130.8 MiB |
| R-68 默认 Rust ACL | 3,087／3,287 ms | 898 ms | 88.3 MiB |

默认 Rust 路径在 11 组均快于同包原包 ACL，整程配对节省中位数为 908 ms。[官方原始样本](evidence/m0.5/r68-read-only-sandbox-official-ab.json)

## R-67 默认前台工作区写入

以同一工作区运行四次 PowerShell 调用。写入组核对实际文件字节，另外测只读组。每个场景预热 2 组，再交替采 11 组。三路使用同一固定本机模型和工具请求，核对结果及元数据并由官方读回 v4 日志。[写入样本](evidence/m0.5/r67-default-write-acl-official-ab.json) · [只读样本](evidence/m0.5/r67-read-only-acl-official-ab.json)

| 权限 | 路径 | 整程 P50／P95 | 首次／后续工具往返 P50 | 峰值提交内存中位数 |
| --- | --- | ---: | ---: | ---: |
| 工作区写入 | 官方 DSH Headless | 11,226／12,283 ms | 855／847 ms | 512.1 MiB |
| 工作区写入 | R-67 原包 ACL | 3,462／3,616 ms | 1,074／731 ms | 128.2 MiB |
| 工作区写入 | R-67 默认 Rust ACL | 2,659／3,174 ms | 864／532 ms | 95.5 MiB |
| 只读 | 官方 DSH Headless | 11,893／12,434 ms | 986／1,001 ms | 513.8 MiB |
| 只读 | R-67 原包 ACL | 4,027／4,307 ms | 1,203／865 ms | 131.0 MiB |
| 只读 | R-67 默认 Rust ACL | 3,237／3,641 ms | 1,019／669 ms | 98.4 MiB |

11 对样本中，默认 Rust 工作区写入的整程耗时均低于同包原包 ACL，配对节省中位数为 804 ms。首次装配 Node 原包的 P50 为 299 ms，其中插件导入 P50 为 198 ms。[写入样本](evidence/m0.5/r67-default-write-acl-official-ab.json)

### PowerShell 未调用与 Worker 复用

以 R-66 解包版为对照，在授予 PowerShell 但未调用的两个 profile 各采 21 对，再交换起始顺序复测。工具声明、系统提示和日志通过对照，所有样本的 Worker 数均为零。仅授权 PowerShell 时，R-67 减 R-66 的配对耗时中位数为 +0.8 和 −1.0 ms。另授权 Web 和 MCP 时为 −5.5 和 −2.6 ms。两种配置的 P95 变化方向均随轮次改变，本次复测无法确认冷启动变慢。[首轮](evidence/m0.5/r67-shell-idle-ab.json) · [换序](evidence/m0.5/r67-shell-idle-ab-reversed.json)

同一 R-67 解包版另采 11 组。直接调用 PowerShell 和先调用原包 `read` 再调用 PowerShell 均仅使用一个 Worker。复用后的连接 P50 从 77 ms 降至低于 0.1 ms，PowerShell 装配 P50 从 296 ms 降至 181 ms，插件导入 P50 从 199 ms 降至 167 ms。下一步定位复用后余下的导入成本。[Worker 复用原始样本](evidence/m0.5/r67-original-shell-startup.json)

## R-66 前台工作流结构化结果

同一个前台 `workflow` 脚本启动两个并行子任务，各自使用独立对象 schema，其中一个先提交无效参数再重试。对照两端的工具声明、结果、成功提交后对下一工具的结算以及 v4 生命周期。预热 2 对后轮换顺序采 11 对，从冷启动测到进程退出。Rust 负责子会话、校验和日志，Node 原包执行工作流。[官方原始样本](evidence/m0.5/r66-structured-workflow-official-ab.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 |
| --- | ---: | ---: |
| 官方 DSH Headless | 7,998／8,294 ms | 522.7 MiB |
| R-66 | 1,938／2,290 ms | 276.4 MiB |

11 对样本中，R-66 的整程耗时均更短。两端使用固定回环模型响应，样本包含启动、并行执行、回填和写盘。[原始样本](evidence/m0.5/r66-structured-workflow-official-ab.json)

千轮续跑及 32 次短读与 R-65 解包版交替采 21 对。33 个模型请求逐字节一致，42 份日志都经锁定原包读回，两端均未启动 Node Worker。整程 P50／P95 为 1,560／1,836 → 1,412／1,706 ms，R-66 减 R-65 的配对差值中位数为 −97 ms。[长会话回归](evidence/m0.5/r66-read-chain-ab.json)

## R-65 `run_code` 团队任务

同一个 `run_code` 程序依次创建、更新、读取及列出团队任务。锁定官方与 R-65 都用 Node 原包运行程序。两端使用相同固定本机模型回包，核对工具声明、根结果、内嵌派发及 v4 读回。预热 2 对后轮换顺序记录 11 对，从冷启动测到进程退出。[原始样本](evidence/m0.5/r65-ptc-official-ab.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 |
| --- | ---: | ---: |
| 官方 DSH Headless | 7,705／7,951 ms | 471.9 MiB |
| R-65 | 2,007／2,216 ms | 267.6 MiB |

R-65 在 11 对中整程均缩短。样本包含模型往返、程序运行和日志写盘。[原始样本](evidence/m0.5/r65-ptc-official-ab.json)

## R-65 千轮续跑与短读

两端续跑同一份 1,000 轮、6,001 条事件的历史，每轮执行 32 次短文件读取与 33 次本机模型请求。预热 2 对后交替采 11 对，组内跑次相隔 125 ms。逐次核对工具调用、结果和元数据，22 份日志都由锁定原包读回。R-65 全程无 Node 兼容 Worker。[解包版与官方原始样本](evidence/m0.5/r65-read-chain-official.json)

| 路径 | 整程 P50／P95 | 首个模型请求 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 10,237／11,314 ms | 7,405 ms | 455.5 MiB |
| R-65 | 1,188／1,561 ms | 204 ms | 26.7 MiB |

另以同源码的诊断构建与 R-65 配对 11 次，33 个请求逐字节一致。模型往返累计 P50 为 937 ms，夹具的读请求体及处理分别为 379 ms、243 ms。会话提交累计 P50 为 185 ms，会话打开 32 ms，其中行解码及物理接纳 15 ms。夹具分段包含本机服务开销。日志同步边界继续沿用现行规则。[诊断原始样本](evidence/m0.5/r65-read-chain-phases.json)

将一次性 UTF-8 校验加字符串解析作为候选。轮换并交换起始顺序，各采 21 对。两轮的请求字节、工具结果和现有提交次数一致，84 份日志都经锁定原包读回。整程 P95 在两轮都增加，行解码的配对差值中位数为 −1.3 和 +1.7 ms。候选已撤回。[首轮](evidence/m0.5/r65-utf8-rows-ab.json) · [换序](evidence/m0.5/r65-utf8-rows-ab-reversed.json)

| 对照 | 行解码 P50／P95（ms） | 整程 P50／P95（ms） |
| --- | ---: | ---: |
| 首轮 R-65 诊断版 → UTF-8 候选 | 22.7／51.7 → 24.9／69.6 | 1,579／1,711 → 1,483／1,874 |
| 换序 R-65 诊断版 → UTF-8 候选 | 15.8／50.1 → 19.4／61.8 | 1,500／1,734 → 1,557／1,776 |

两轮基线中每次运行有 99 次日志同步，累计同步 P50 约 179 ms，编码、定位和写入累计 P50 各低于 7 ms。后续配对脚本同时收集日志读写阶段。[首轮写盘分段](evidence/m0.5/r65-utf8-rows-ab.json)

## R-64 试用 Rust 工作区写入 ACL

官方与同一解包版的两种 ACL 后端均使用独立权限的工作区和临时根，每组运行四次 `pwsh` 调用并验证实际文件。固定本机模型回包，预热 2 组后交替采 11 组。相同的工具内容及元数据均能由锁定版 DSH 读回。[整程原始样本](evidence/m0.5/r64-workspace-write-official-ab.json)

| 路径 | 整程 P50／P95 | 首次／后续工具往返 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 10,714／10,941 ms | 856／809 ms | 511.9 MiB |
| R-64 原包 ACL | 3,338／3,663 ms | 1,042／714 ms | 128.4 MiB |
| R-64 显式 Rust ACL | 2,667／2,942 ms | 879／518 ms | 95.6 MiB |

显式 Rust ACL 在 11 组中整程和首次工具往返均短于同包原包路径。整程配对节省中位数为 720 ms，首次工具往返配对节省中位数为 181 ms。Rust 路径首次工具往返的 P50 仍比官方长 23 ms，其首个模型请求的 P50 为 84 ms，官方为 7,197 ms。[逐对样本](evidence/m0.5/r64-workspace-write-official-ab.json)

独立进程对照用同一原包准备授权、同一 Rust Job 和同一条 PowerShell 写入命令。预热 2 组、轮换采 21 组后，原包与 Rust 受限运行的 P50／P95 为 748／916 → 533／654 ms，配对节省中位数为 234 ms，21 组中 20 组缩短。验证确实写入，原包卸载时删除临时目录。[独立进程样本](evidence/m0.5/r64-workspace-write-stages.json)

## R-63 前台工作流

用相同的前台 `workflow` 工具声明运行一个包含两个并行文本子任务的脚本。对照两端的结果回填及 v4 生命周期。预热 2 对后交替采 11 对，包含启动、子任务、父模型回填和退出。Rust 持有父子会话及模型请求，锁定 Node 原包执行编排。[官方原始样本](evidence/m0.5/r63-workflow-official-ab.json) · [解包行为](evidence/m0.5/r63-workflow-package-proof.json)

| 路径 | 整程 P50／P95 | 峰值提交内存中位数 |
| --- | ---: | ---: |
| 官方 DSH Headless | 7,842／8,161 ms | 519.0 MiB |
| R-63 | 1,998／2,203 ms | 276.0 MiB |

两个版本另用一次无工具短对话和连续 `web_fetch`、MCP 调用检查主流程。每轮各采 21 对，使用本机固定模型与工具响应。两种场景均未启动 Node Worker。无工具场景的分组 P50 两轮均上升，但逐对计算的差值中位数分别为 −0.8 和 +3.1 ms，同包 A/A 为 −1.6 ms，P95 的变化方向也随轮次变化。Web 与 MCP 混合场景的 P50 变化随轮次反向。此次采样无法确认主流程性能退化。[首轮 A/B](evidence/m0.5/r63-main-before-after.json) · [换序 A/B](evidence/m0.5/r63-main-before-after-reversed.json) · [同包 A/A](evidence/m0.5/r63-main-aa.json)

| 对照 | 无工具整程 P50／P95（ms） | Web 与 MCP 整程 P50／P95（ms） |
| --- | ---: | ---: |
| 首轮 R-62 → R-63 | 133／217 → 162／277 | 210／399 → 216／362 |
| 换序 R-62 → R-63 | 112／422 → 137／391 | 192／331 → 146／330 |
| 同包 R-63 A → R-63 A | 124／264 → 107／195 | 203／292 → 174／309 |

## R-63 前台 PowerShell 工作区写入

三条路径均以 `workspace-write` 运行四次 PowerShell 调用。每次在同一临时工作区写入、读回固定内容，整程结束后核对实际文件。固定本机模型并预热 2 组，交替采 11 组。三路的工具内容及元数据一致，日志均由锁定版 DSH 读回。[整程原始样本](evidence/m0.5/r63-pwsh-workspace-write-official-ab.json)

| 路径 | 整程 P50／P95 | 首次／后续工具往返 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 10,879／11,432 ms | 845／825 ms | 511.2 MiB |
| R-63 默认 Rust Job | 3,412／3,699 ms | 1,061／725 ms | 128.2 MiB |
| R-63 原包 Job 回退 | 3,828／4,044 ms | 878／804 ms | 156.5 MiB |

默认路径在 11 组整程均快于同包回退，配对节省中位数为 374 ms。默认路径在首个获准工具调用时装配 Node，装配 P50／P95 为 304／328 ms。其中连接中位数为 82 ms，导入插件为 200 ms。首工具结果比官方晚约 216 ms，首个模型请求从官方的 7,301 ms 降到 82 ms。[分段样本](evidence/m0.5/r63-pwsh-workspace-write-official-ab.json)

独立分段用锁定的 `sandbox-local` 为同一个会话准备工作区及私有临时目录的写入授权，再用相同 PowerShell 命令、同一 Rust Job 和同一目录测量。预热 2 组后轮换顺序采 21 组。Rust Job 的无 ACL 参考 P50／P95 为 589／743 ms，加入原包 ACL 运行器为 744／930 ms。逐对增量中位数为 156 ms，21 组中 19 组为正。这个差值包含 ACL 子进程启动与受限执行，原生候选的实际收益仍须对照实测。单次准备空工作区授权耗时 18 ms，私有临时目录在原包卸载时被回收。[独立进程样本](evidence/m0.5/r63-pwsh-workspace-write-stages.json)

## R-62 默认只读 ACL

同一 Windows 解包版执行四条固定的只读 PowerShell 命令。对照仅指定 `--shell-acl-backend dsh`，候选使用默认选路。预热 2 对后交替采 21 对，整程 P50／P95 为 **3,932／4,451 → 3,183／3,572 ms**，21 对均缩短，配对收益中位数为 717 ms。后续单次工具往返 P50 为 852 → 663 ms，峰值提交内存中位数为 129.9 → 97.6 MiB。逐次核对工具内容和元数据。新增兼容回归覆盖主进程自然退出后的子进程回收、取消和原包识别的启动失败。[同包 A/B](evidence/m0.5/r62-acl-cli-ab.json) · [生命周期证据](evidence/m0.5/r62-acl-lifecycle.json)

另在固定本机模型回包下与官方 DSH Headless 同机采 11 组，预热 2 组。三条路径逐次核对四个工具调用的内容、元数据及锁定原包日志读回。R-62 默认原生在 11 组整程均更快，同包的配对收益中位数为 821 ms。[官方三路对照](evidence/m0.5/r62-acl-official-ab.json)

| 路径 | 整程 P50／P95 | 后续单次工具往返 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 11,493／11,755 ms | 963 ms | 513.9 MiB |
| R-62 原包 ACL 回退 | 3,940／4,281 ms | 853 ms | 130.3 MiB |
| R-62 默认 Rust ACL | 3,129／3,434 ms | 660 ms | 98.2 MiB |

## R-61 原生只读 ACL

锁定官方 Headless 和 R-61 的两条 ACL 路径均执行四条固定的只读 `pwsh` 命令。预热 2 组后交替采 11 组。三路逐次核对工具内容、元数据及官方日志读回。R-61 两条路径均使用 Rust Job。[三路原始样本](evidence/m0.5/r61-acl-official-ab.json)

| 路径 | 整程 P50／P95 | 首次／后续工具往返 P50 | 峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 DSH Headless | 11,427／12,298 ms | 979／971 ms | 514.0 MiB |
| R-61 默认原包 ACL | 3,897／4,348 ms | 1,187／849 ms | 130.7 MiB |
| R-61 显式 Rust ACL | 3,150／3,598 ms | 981／660 ms | 98.3 MiB |

四次调用全部进入对应执行路径。同包原生 ACL 的 11 组整程均缩短，配对收益中位数 774 ms。原生路径首条工具往返 P95 在该轮为 1,394 ms，默认原包为 1,310 ms。独立脚本化对照的首条 P95 变化方向相反，继续分段复查首用装配。[三路对照](evidence/m0.5/r61-acl-official-ab.json) · [脚本化配对](evidence/m0.5/r61-acl-cli-ab.json)

使用同一个 PowerShell 命令和同一临时工作区，轮换每轮的执行顺序。R-60 单独对照中，Rust Job 内原包 ACL 每条命令增加的配对耗时中位数为 237 ms。原生候选对照中，原包 ACL 加 Rust Job 的 P50／P95 为 787／839 ms，原生令牌加 Rust Job 为 577／683 ms。配对节省中位数为 203 ms。每轮均采 21 组。原生与原包都拒绝向工作区和临时目录写入，且允许受限进程通过管道读取子进程返回的固定文件内容。[R-60 分段](evidence/m0.5/r60-pwsh-acl-stages.json) · [候选隔离对照](evidence/m0.5/r61-acl-candidate-ab.json)

同一解包版从 `run --script` 运行四条固定只读 PowerShell 命令。双方均使用 Rust Job，只切换 ACL。预热 2 对后交替采 21 对，整程 P50／P95 从 3,975／4,185 降到 3,235／3,474 ms，峰值提交内存中位数从 130.1 降至 97.4 MiB。21 对均缩短，配对中位收益 775 ms。逐次核对工具文本与元数据。[同包 A/B](evidence/m0.5/r61-acl-cli-ab.json) · [行为对照](evidence/m0.5/r61-acl-cli-proof.json)

## R-60 短文本冷启动

固定回环模型的一次无工具短对话，预热 2 对后交替采 11 对。官方整程 P50／P95 为 **7,317／7,543 ms**，R-60 为 **87／94 ms**。首请求 P50 从 7,200 降到 67 ms，进程树峰值提交内存中位数从 367.8 降到 6.9 MiB。官方启动完整 Headless profile，关闭自动标题。R-60 按任务装配，全程无 Node 兼容 Worker。该轮为连续采样，上一版的官方对照在相邻进程间间隔 125 ms，版本差异以独立配对回归为准。[原始样本](evidence/m0.5/r60-performance-cold-official.json)

## R-60 子代理续跑

复制同一份已结算的父子会话，由父会话运行 `send_message`，唤醒空闲的直接子会话。双方核对送达回执、子会话发出一次模型请求，以及锁定原包读回时的一次消息投递。预热 2 对后交替采 11 对。官方与 R-60 的整程 P50／P95 分别为 **7,319／7,815 ms** 和 **1,270／1,872 ms**，进程树峰值提交内存中位数为 **416.2 → 123.8 MiB**。R-60 在本用例按需使用锁定 Node 原包，Rust 管理会话、调度和日志。[官方对照](evidence/m0.5/subagent-message-official-ab.json) · [兼容范围](m0.md#m03-r60-子代理消息与中断)

| 主流程对照，R-59 → R-60 | 第一轮整程 P50／P95 | 交换起始顺序整程 P50／P95 |
| --- | ---: | ---: |
| 无工具对话 | 102／242 → 104／263 ms | 99／363 → 98／245 ms |
| Web 与 MCP 混用 | 140／237 → 175／395 ms | 155／356 → 152／315 ms |

每轮配对采 31 对。两轮的整程 P95 变化方向相反。混用的首条工具往返 P95 为 29 → 22 ms 与 24 → 22 ms，慢样本差异主要出现在首个模型请求前，两版均未启动 Node Worker。另以同一 R-60 二进制交替采 21 对，混用两组整程 P95 分别为 276 和 382 ms。版本间记录保留，尾延迟继续分段定位。[第一轮](evidence/m0.5/subagent-message-main-ab.json) · [交换起始顺序](evidence/m0.5/subagent-message-main-ab-reversed.json) · [同一二进制校准](evidence/m0.5/r60-performance-paths-aa.json)

## R-60 前台 PowerShell

只读工作区中固定顺序执行四条短命令。预热 2 对后交替采 11 对，三条路径的工具结果和元数据一致，锁定原包可读回各自的日志。[原始样本](evidence/m0.5/r60-performance-pwsh-official.json)

| 执行路径 | 整程 P50／P95 | 首次／后续工具往返 P50 | 进程树峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| 官方 Headless | 11,387／12,616 ms | 983／965 ms | 514.5 MiB |
| R-60 默认 Rust Job，按需装配原包 | 3,934／4,232 ms | 1,176／859 ms | 130.7 MiB |
| R-60 切回原包 Job | 4,341／4,913 ms | 1,008／933 ms | 150.7 MiB |

R-60 首条调用包含一次 Node 兼容 Worker 装配，独立配对中装配 P50 约 298 ms，其中原包导入约 195 ms。随后的调用仍各自启动 ACL 运行器和 PowerShell。下一步分别量化这两段的本地成本。[装配分段](evidence/m0.5/r60-performance-paths-aa.json)

## R-60 千轮续跑与短读

从同一份 1,000 轮、6,001 条事件的历史恢复，连续执行 32 次短文件读取。每次完整任务发出 33 个模型请求，逐次核对工具调用、结果和元数据，22 份测量会话均由锁定原包读回。预热 2 对后交替采 11 对，官方整程 P50／P95 为 **10,307／10,819 ms**，R-60 为 **1,223／1,451 ms**。峰值提交内存中位数为 **456.1 → 26.5 MiB**。从模型第一次调用工具到最后一次回填完成的累计窗口 P50 为 2,858 → 1,057 ms。R-60 全程无 Node 兼容 Worker。[原始样本](evidence/m0.5/r60-performance-read-chain-official.json)

## R-59 冷启动及主路径回归

同一解包版与官方对照短文本冷启动。各预热 2 轮，交替采 11 对，核对最终答案和原包日志。整程 P50／P95 为官方 7,520／8,122 ms，R-59 为 174／299 ms。峰值提交内存中位数为 367.1 → 6.9 MiB，R-59 未启动 Node 兼容 Worker。[官方对照](evidence/m0.5/r59-final-official-cold.json)

| 回归任务 | 对照方式 | 整程 P50／P95，ms |
| --- | --- | --- |
| 无工具对话 | R-58 → R-59，51 对 | 100／285 → 103／271 |
| Web 与 MCP 混用 | R-58 → R-59，51 对 | 172／326 → 197／399 |
| 千轮续跑与 32 次短读 | R-58 → R-59，21 对 | 1,395／1,597 → 1,377／1,738 |
| Web 与 MCP 混用 | R-58 与自身，31 对 | 171／294 与 183／427 |

最初两轮 21 对的无工具和混用结果随起始顺序和样本聚合变化。51 对中混用的首个工具往返 P95 为 25 → 28 ms，首个模型请求 P95 为 227 → 319 ms。同一二进制的混用 P95 也有 133 ms 的组间差异。长历史配对逐次核对相同模型请求、工具结果和日志，首个模型请求 P95 为 413 → 339 ms。主路径实测存在尾延迟波动，仍需分段归因。[第一轮](evidence/m0.5/subagent-control-main-ab.json) · [交换顺序](evidence/m0.5/subagent-control-main-ab-reversed.json) · [51 对复测](evidence/m0.5/subagent-control-main-ab-expanded.json) · [同一二进制对照](evidence/m0.5/subagent-control-main-aa.json) · [长历史配对](evidence/m0.5/subagent-control-long-resume-ab.json)

## R-58 同机对照

一个标准 Streamable HTTP 服务和一个标准 stdio 服务，完整任务含两次 HTTP 调用与一次 stdio 调用。官方对照预热 2 对后交替测 11 对，核对声明、模型收到的结果、官方日志读回与 stdio 子进程回收。官方整程 P50／P95 为 7,824／8,033 ms，R-58 默认 Rust 为 596／699 ms。峰值提交内存中位数为 467.0 → 70.7 MiB。[官方样本](evidence/m0.5/mcp-mixed-auto-official-ab.json)

同一 R-58 解包二进制用 `--mcp-backend dsh` 切回原包，再和默认 Rust 各交替测 21 对。交换起始顺序后复测 21 对。整程 P50／P95 两次分别为 770／878 → 385／584 ms 和 870／1,002 → 465／752 ms。两组声明、系统提示、结果与日志一致，运行原包与 Rust 时峰值内存中位数约为 149.9 和 70.7 MiB。[同包 A/B](evidence/m0.5/mcp-mixed-auto-package-ab.json) · [交换顺序](evidence/m0.5/mcp-mixed-auto-package-ab-reversed.json)

## R-58 主路径同机对照

| 完整任务 | 官方 P50／P95 | R-58 P50／P95 | 进程树峰值提交内存中位数 | 样本 |
| --- | ---: | ---: | ---: | --- |
| 新会话短文本，无工具 | 7,481／7,690 ms | 222／339 ms | 367.5 → 6.9 MiB | [冷启动](evidence/m0.5/r58-final-official-cold.json) |
| 千轮续跑，加 32 次短文件读取 | 10,116／10,966 ms | 1,276／1,868 ms | 455.5 → 26.7 MiB | [长历史](evidence/m0.5/r58-final-official-read-chain.json) |
| 四次标准直连 HTML 抓取 | 7,808／8,135 ms | 354／459 ms | 411.8 → 8.2 MiB | [HTML](evidence/m0.5/r58-final-official-html.json) |
| 两次标准 MCP stdio 调用 | 7,719／8,297 ms | 528／831 ms | 432.4 → 38.3 MiB | [MCP stdio](evidence/m0.5/r58-final-official-stdio.json) |
| 读取一张标准 PNG 并内联给模型 | 7,558／7,856 ms | 196／407 ms | 399.9 → 7.3 MiB | [图片](evidence/m0.5/r58-final-official-image.json) |

各场景预热 2 对并交替采 11 对。官方使用完整 Headless profile，计时场景关闭自动标题。DSHR 按任务加载需要的能力。千轮场景从 6,001 条事件起步，核对 33 次请求及逐次工具结果和元数据，第一个模型请求的 P50 从官方的 7,374 ms 降至 R-58 的 266 ms。HTML 对照逐字核对模型接收的文本、截断与持久化。MCP 使用默认路径，比较两次调用的声明、可见结果与错误返回。样本会话由锁定原包读回。[原始长历史样本](evidence/m0.5/r58-final-official-read-chain.json) · [HTML 对照](evidence/m0.5/r58-final-official-html.json) · [MCP 对照](evidence/m0.5/r58-final-official-stdio.json)

图片使用合成的 512×384 PNG，官方在 Files 端点收到 400 后转内联，三个路径核对相同的工具声明、持久化结果和内联字节。用同一 R-58 二进制强制原包附件后端时，整程 P50 为 550 ms，原生为 196 ms，工具往返 P50 从 317 降到 16 ms。包含图片的会话日志另通过官方和 Rust 的双向续跑。[三路图片对照](evidence/m0.5/r58-final-official-image.json)

## 已测量的版本间变化

R-55 与 R-56 使用相同配置，同机各采 21 对后交换起始顺序再测一轮。纯对话的配对差值中位数分别增加 4.0 ms 与 2.1 ms。Web 与 MCP 混用的整程 P95 两轮分别为 366 → 444 ms 与 266 → 305 ms，首个模型请求 P95 也上升，首条工具往返 P95 分别为 23 → 16 ms 和 14 → 15 ms。[第一轮](evidence/m0.5/model-connection-release-ab.json) · [交换顺序](evidence/m0.5/model-connection-release-ab-reversed.json)

这两轮的混用样本默认使用 Rust Web 和 Rust MCP，Node Worker 数始终为零。慢样本在首个模型请求前已积累明显延迟。后续用 R-57 的单一诊断构建，预热 2 对并交替测 21 对，仅切换 Streamable HTTP MCP 后端，两边核对工具声明、系统提示、结果和官方日志读回。[R-57 分段样本](evidence/m0.5/r57-mixed-mcp-phases.json)

| 混用配置 | 整程 P50／P95 | 首个模型请求 P50 | 进程树峰值提交内存中位数 |
| --- | ---: | ---: | ---: |
| Rust Web 和锁定 Node MCP | 674／834 ms | 566 ms | 84.3 MiB |
| Rust Web 和 Rust MCP | 154／258 ms | 86 ms | 8.1 MiB |

Node MCP 装配 P50 为 437 ms，其中插件导入约 222 ms。Rust MCP 的 HTTP 客户端构建、协商、工具清单读取、schema 编译 P50 分别为 0.06、4.07、0.51、1.05 ms。同一全 Rust 混用任务的会话提交 P50 累计为 41.9 ms，工具执行为 3.7 ms。余下优先拆进程启动到首个请求的本地装配和写盘，保留现有会话提交边界。[原始分段计时](evidence/m0.5/r57-mixed-mcp-phases.json)

单独使用 stdio 的 R-57 官方对照 P95 为 897 ms，R-56 的独立官方对照为 674 ms。使用两版解包二进制直接配对复测，各轮 21 对，R-56 → R-57 整程 P50／P95 为 426／657 → 449／678 ms 与 444／661 → 436／565 ms。交换顺序后变化方向反转。两轮均核对工具声明、系统提示、结果和官方日志读回。[第一轮](evidence/m0.5/r57-stdio-release-ab.json) · [交换顺序](evidence/m0.5/r57-stdio-release-ab-reversed.json)

同一 R-57 解包版另测一个 HTTP 和一个 stdio MCP 服务的组合。默认配置回退到 Node，显式 `--mcp-backend rust` 走两条 Rust 传输。预热 2 对后交替测 21 对，每次两条 HTTP 调用和一条 stdio 调用。整程 P50／P95 为 775／1,080 → 305／405 ms，峰值提交内存中位数为 149.9 → 70.7 MiB。两端工具声明、提示、结果及官方读回一致，stdio 进程均退出。下一批先验证此组合的自动选路和回退，显式 Rust 成绩用于衡量候选收益。[同一二进制 A/B](evidence/m0.5/r57-mixed-transport-ab.json)

## 复现

在仓库根目录依次运行。令 `$dsh` 指向锁定 npm 安装目录，`$r58Cli` 指向 R-58 解包后的 `dshr.exe`。版本间对照另用 `$r57Cli` 和 `$r56Cli`。

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_PAUSE_MS = '125'
$env:DSHR_BENCH_ORIGINAL_LOG_READBACK = '1'
node tools/m0.2/cli-bench.mjs $dsh $r58Cli 11 messages initialized text > target/r58-final-official-cold.json
$env:DSHR_BENCH_PRIOR_TURNS = '1000'
$env:DSHR_BENCH_READ_BACKEND = 'rust'
node tools/m0.2/cli-bench.mjs $dsh $r58Cli 11 messages resume read-chain > target/r58-final-official-read-chain.json
node tools/m0.5/web-interop.mjs $dsh $r58Cli target/r58-final-official-html.json --http-html-bench 11
node tools/m0.5/mcp-interop.mjs $dsh $r58Cli target/r58-final-official-stdio.json --official-auto-stdio-ab 11
node tools/m0.5/read-image-baseline.mjs $dsh target/r58-final-official-image.json $r58Cli 11
node tools/m0.5/mcp-interop.mjs $dsh $r57Cli target/r57-mixed-transport-ab.json --mixed-transport-ab 21
node tools/m0.5/mcp-interop.mjs $dsh $r57Cli target/r57-stdio-release-ab.json --stdio-build-ab 21 $r56Cli
$env:DSHR_BENCH_REVERSE_MCP = '1'
node tools/m0.5/mcp-interop.mjs $dsh $r57Cli target/r57-stdio-release-ab-reversed.json --stdio-build-ab 21 $r56Cli
```

混用分段用 `agent-phase-timings` 构建的 `$diag`，两条路径使用同一可执行文件。对照只强制选择 Node MCP，Web 仍按默认选路。

```powershell
cargo build --release --offline --locked -p dshr-agent-core --features agent-phase-timings
$diag = (Resolve-Path target/release/dshr.exe).Path
$env:DSHR_BENCH_MIXED_CASES = 'plain,mcp,mixed'
$env:DSHR_BENCH_MCP_STARTUP = '1'
$env:DSHR_BENCH_ORIGINAL_MCP_LABEL = 'control'
node tools/m0.5/mixed-tool-costs.mjs $dsh $diag target/r57-mixed-mcp-phases.json 21 $diag
```

R-58 的 MCP 测试使用最新试用包解出的 `$r58Cli`。

```powershell
Remove-Item Env:DSHR_BENCH_REVERSE_MCP -ErrorAction SilentlyContinue
node tools/m0.5/mcp-interop.mjs $dsh $r58Cli target/mcp-mixed-auto-package-proof.json --mixed-transport-auto
node tools/m0.5/mcp-interop.mjs $dsh $r58Cli target/mcp-mixed-auto-package-ab.json --mixed-transport-auto-ab 21
$env:DSHR_BENCH_REVERSE_MCP = '1'
node tools/m0.5/mcp-interop.mjs $dsh $r58Cli target/mcp-mixed-auto-package-ab-reversed.json --mixed-transport-auto-ab 21
Remove-Item Env:DSHR_BENCH_REVERSE_MCP
node tools/m0.5/mcp-interop.mjs $dsh $r58Cli target/mcp-mixed-auto-official-ab.json --official-mixed-transport-ab 11
```

R-59 与 R-58 的版本对照用各自解包的 `$r59Cli` 和 `$r58Cli`。

```powershell
$env:DSHR_BENCH_MIXED_CASES = 'plain,mixed'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r58Cli target/subagent-control-main-aa.json 31 $r58Cli
node tools/m0.5/mixed-tool-costs.mjs $dsh $r59Cli target/subagent-control-main-ab-expanded.json 51 $r58Cli
$env:DSHR_BENCH_CONTROL_CLI = $r58Cli
$env:DSHR_BENCH_PRIOR_TURNS = '1000'
$env:DSHR_BENCH_READ_BACKEND = 'rust'
node tools/m0.2/cli-bench.mjs $dsh $r59Cli 21 messages resume read-chain > target/subagent-control-long-resume-ab.json
Remove-Item Env:DSHR_BENCH_CONTROL_CLI
node tools/m0.2/cli-bench.mjs $dsh $r59Cli 11 messages initialized text > target/r59-final-official-cold.json
```

R-60 的子代理续跑和主流程回归使用对应 ZIP 解包的 `$r60Cli`。

```powershell
node tools/m0.5/subagent-message-headless.mjs $dsh $r60Cli target/subagent-message-official-ab.json 11
$env:DSHR_BENCH_MIXED_CASES = 'plain,mixed'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r60Cli target/subagent-message-main-ab.json 31 $r59Cli
node tools/m0.5/mixed-tool-costs.mjs $dsh $r59Cli target/subagent-message-main-ab-reversed.json 31 $r60Cli
$env:DSHR_BENCH_MIXED_CASES = 'plain,shellIdle,shell,mixed'
$env:DSHR_BENCH_SHELL_STARTUP = '1'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r60Cli target/r60-performance-paths-aa.json 21 $r60Cli
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r60Cli
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r60-performance-pwsh-official.json 11 read-only
node tools/m0.2/cli-bench.mjs $dsh $r60Cli 11 messages initialized text > target/r60-performance-cold-official.json
$env:DSHR_BENCH_ORIGINAL_LOG_READBACK = '1'
$env:DSHR_BENCH_PRIOR_TURNS = '1000'
$env:DSHR_BENCH_READ_BACKEND = 'rust'
node tools/m0.2/cli-bench.mjs $dsh $r60Cli 11 messages resume read-chain > target/r60-performance-read-chain-official.json
```

R-61 的解包版为 `$r61Cli`，隔离探针使用保留在 `target/performance` 的开发构建。

```powershell
$env:DSHR_BENCH_JOB_BIN = $r60Cli
$env:DSHR_BENCH_WINDOWS_ACL = '1'
node tools/m0.5/windows-job-pwsh-bench.mjs $dsh $env:DSHR_PROCESS_TREE_EXE target/r60-pwsh-acl-stages.json 21
$env:DSHR_BENCH_NATIVE_ACL_BIN = (Resolve-Path target/performance/dshr-native-readonly-acl-candidate.exe).Path
node tools/m0.5/windows-job-pwsh-bench.mjs $dsh $env:DSHR_PROCESS_TREE_EXE target/r61-acl-candidate-ab.json 21
$env:DSHR_TEST_NATIVE_ACL = '1'
node tools/m0.5/cli-shell-interop.mjs $dsh $r61Cli target/r61-acl-cli-ab.json 21
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r61Cli
$env:DSHR_BENCH_NATIVE_ACL = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r61-acl-official-ab.json 11 read-only
```

R-62 对照使用解包后的 `$r62Cli`，样本中的原生路径省略 ACL 参数。

```powershell
$env:DSHR_TEST_READ_ONLY_ACL = '1'
node tools/m0.5/windows-job-lifecycle.mjs $dsh $r62Cli target/r62-acl-lifecycle.json
$env:DSHR_TEST_NATIVE_ACL = '1'
$env:DSHR_TEST_NATIVE_ACL_DEFAULT = '1'
node tools/m0.5/cli-shell-interop.mjs $dsh $r62Cli target/r62-acl-cli-ab.json 21
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r62Cli
$env:DSHR_BENCH_NATIVE_ACL = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r62-acl-official-ab.json 11 read-only
```

R-63 对照使用解包的 `$r63Cli`，仍使用本机回环模型和相同脚本。

```powershell
node tools/m0.5/workflow-headless.mjs $dsh $r63Cli target/r63-workflow-official-ab.json 11
$env:DSHR_BENCH_MIXED_CASES = 'plain,mixed'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r63Cli target/r63-main-before-after.json 21 $r62Cli
node tools/m0.5/mixed-tool-costs.mjs $dsh $r62Cli target/r63-main-before-after-reversed.json 21 $r63Cli
node tools/m0.5/mixed-tool-costs.mjs $dsh $r63Cli target/r63-main-aa.json 21 $r63Cli
```

工作区写入对照每次运行后检查实际落盘的内容。分段脚本由锁定版 `sandbox-local` 为固定测试会话准备工作区和私有临时目录的权限，随后复用同一授权测进程开销。

```powershell
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r63Cli
$env:DSHR_BENCH_SHELL_STARTUP = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r63-pwsh-workspace-write-official-ab.json 11 workspace-write
$env:DSHR_BENCH_JOB_BIN = $r63Cli
$env:DSHR_BENCH_WINDOWS_ACL = '1'
node tools/m0.5/windows-job-pwsh-bench.mjs $dsh $env:DSHR_PROCESS_TREE_EXE target/r63-pwsh-workspace-write-stages.json 21 workspace-write
```

R-64 使用解包的 `$r64Cli`。工作区和临时根均由夹具创建在独立 ACL 的目录。整程对照给同一二进制分别传入 `--shell-acl-backend dsh` 和 `--shell-acl-backend rust`。

```powershell
Remove-Item Env:DSHR_TEST_NATIVE_ACL_DEFAULT -ErrorAction SilentlyContinue
$env:DSHR_TEST_NATIVE_ACL = '1'
$env:DSHR_TEST_NATIVE_WRITE_ACL = '1'
$env:DSHR_TEST_READ_ONLY_ACL = '1'
node tools/m0.5/windows-job-lifecycle.mjs $dsh $r64Cli target/r64-workspace-write-lifecycle.json
node tools/m0.5/cli-shell-interop.mjs $dsh $r64Cli target/r64-workspace-write-package-proof.json
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r64Cli
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_NATIVE_ACL = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r64-workspace-write-official-ab.json 11 workspace-write
$env:DSHR_BENCH_JOB_BIN = $r64Cli
$env:DSHR_BENCH_WINDOWS_ACL = '1'
$env:DSHR_BENCH_NATIVE_ACL_BIN = $r64Cli
node tools/m0.5/windows-job-pwsh-bench.mjs $dsh $env:DSHR_PROCESS_TREE_EXE target/r64-workspace-write-stages.json 21 workspace-write
```

R-68 对照使用解包的 `$r68Cli`。原始配对使用 R-67 同逻辑诊断构建 `$r67Diagnostic`。用 R-67 解包版可以复测整程与装配数据。

```powershell
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_MIXED_CASES = 'shell,sharedShell,shellIdle'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r67Diagnostic target/r68-read-only-sandbox-reversed-ab.json 21 $r68Cli
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r68Cli
$env:DSHR_BENCH_NATIVE_ACL = '1'
$env:DSHR_TEST_NATIVE_ACL_DEFAULT = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r68-read-only-sandbox-official-ab.json 11 read-only
```

R-67 对照使用解包的 `$r67Cli`。候选走实际默认选路，同包对照显式启用原包 ACL。

```powershell
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r67Cli
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_NATIVE_ACL = '1'
$env:DSHR_TEST_NATIVE_ACL_DEFAULT = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r67-default-write-acl-official-ab.json 11 workspace-write
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r67-read-only-acl-official-ab.json 11 read-only
```

用 R-66 解包版 `$r66Cli` 对照 R-67 的闲置授权，并在同一 R-67 进程中验证 Worker 复用。

```powershell
$env:DSHR_BENCH_MIXED_CASES = 'shellIdle,mixedIdle'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r67Cli target/r67-shell-idle-ab.json 21 $r66Cli
node tools/m0.5/mixed-tool-costs.mjs $dsh $r66Cli target/r67-shell-idle-ab-reversed.json 21 $r67Cli
$env:DSHR_BENCH_MIXED_CASES = 'shell,sharedShell'
$env:DSHR_BENCH_SHELL_STARTUP = '1'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r67Cli target/r67-original-shell-startup.json 11
```

R-66 对照使用解包的 `$r66Cli`。测试入口同时检查文本流程、结构化结果提交、无效参数重试、取消及官方续跑。

```powershell
$env:DSHR_TEST_WORKFLOW_STRUCTURED = '1'
node tools/m0.5/workflow-headless.mjs $dsh $r66Cli target/r66-structured-workflow-official-ab.json 11
```

R-65 对照使用解包的 `$r65Cli`。测试入口同时检查权限、内嵌日志、取消、只读算术程序及官方续跑。

```powershell
node tools/m0.5/ptc-headless.mjs $dsh $r65Cli target/r65-ptc-official-ab.json 11
```

R-73 用相同夹具的 `files` 模式对照内嵌文本文件调用。

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
node tools/m0.5/ptc-headless.mjs $dsh $r73Cli target/r73-ptc-files-official.json 21 files
```

同一 R-73 解包版采集 PowerShell 剩余装配开销。

```powershell
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_MIXED_CASES = 'shell,sharedShell,shellIdle'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r73Cli target/r73-shell-phases.json 11
```

R-74 用同一个解包版分别运行默认选路及显式原包路径。

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_MIXED_CASES = 'shell,sharedShell,shellIdle'
$env:DSHR_BENCH_NATIVE_SHELL_LABEL = 'candidate'
$env:DSHR_BENCH_SHELL_CANDIDATE = 'auto'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r74Cli target/r74-pwsh-auto-ab.json 21 $r74Cli
Remove-Item Env:DSHR_BENCH_SHELL_STARTUP
$env:DSHR_BENCH_DSHR_SHELL_BIN = $r74Cli
$env:DSHR_BENCH_NATIVE_ACL = '1'
$env:DSHR_TEST_NATIVE_ACL_DEFAULT = '1'
node tools/m0.5/headless-pwsh-baseline.mjs $dsh target/r74-pwsh-official-ab.json 11 read-only
```

R-74 混合链使用同一解包版及两种合成 HTML 输入。

```powershell
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_MIXED_CASES = 'codingChain,codingTableChain'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r74Cli target/r74-mixed-coding-phases.json 9
```

R-75 的表格兼容与性能复现。

```powershell
$env:DSHR_HTML_GENERATED = '1'
node tools/m0.5/web-markdown-oracle.mjs $dsh target/r75-table-oracle.json
cargo run --offline --locked --release -p dshr-agent-core --example web-markdown-conformance -- target/r75-table-oracle.json
$env:DSHR_PROCESS_TREE_EXE = (Resolve-Path target/release/examples/measure_process_tree.exe).Path
$env:DSHR_BENCH_SHELL_STARTUP = '1'
$env:DSHR_BENCH_MIXED_CASES = 'codingTableChain,codingChain'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r75Cli target/r75-web-table-mixed-ab.json 21 $r74Cli
$env:DSHR_BENCH_MIXED_CASES = 'codingChain'
node tools/m0.5/mixed-tool-costs.mjs $dsh $r74Cli target/r75-web-table-plain-reversed.json 21 $r75Cli
node tools/m0.5/web-interop.mjs $dsh $r75Cli target/r75-web-table-official-ab.json --http-tables-bench 11
```

R-65 长历史使用解包的 `$r65Cli`。`$r65Diag` 为同源码启用 `dshr-agent-core/agent-phase-timings` 的构建，`$utf8Rows` 为相同功能标志的 UTF-8 候选。测量 stdout 保存为 JSON。

```powershell
$env:DSHR_BENCH_ORIGINAL_LOG_READBACK = '1'
$env:DSHR_BENCH_PRIOR_TURNS = '1000'
$env:DSHR_BENCH_READ_BACKEND = 'rust'
$env:DSHR_BENCH_PAUSE_MS = '125'
node tools/m0.2/cli-bench.mjs $dsh $r65Cli 11 messages resume read-chain > target/r65-read-chain-official.json
$env:DSHR_BENCH_CONTROL_CLI = $r65Cli
$env:DSHR_BENCH_AGENT_PHASES = '1'
$env:DSHR_BENCH_EXACT_BODY = '1'
node tools/m0.2/cli-bench.mjs $dsh $r65Diag 11 messages resume read-chain > target/r65-read-chain-phases.json
$env:DSHR_BENCH_AGENT_PHASES_CONTROL = '1'
$env:DSHR_BENCH_CONTROL_CLI = $r65Diag
node tools/m0.2/cli-bench.mjs $dsh $utf8Rows 21 messages resume read-chain > target/r65-utf8-rows-ab.json
$env:DSHR_BENCH_CONTROL_CLI = $utf8Rows
node tools/m0.2/cli-bench.mjs $dsh $r65Diag 21 messages resume read-chain > target/r65-utf8-rows-ab-reversed.json
```

## 当前验收进度

R-83 的 Windows x64 数据涵盖冷启动、千轮续跑、混合工具链、复杂 HTML 和真实 DeepSeek Flash 续跑。插件配置的执行位置和已知差异见逐项清单。[兼容清单](../plan/m0-native-inventory.md) · [发布校验](evidence/m0.5/windows-preview.json)
