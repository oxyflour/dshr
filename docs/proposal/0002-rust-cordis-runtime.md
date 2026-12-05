# Rust Cordis 内核选型

`P-0002` · `draft` · 2026-11-29，2026-12-05 更新

Rust 持有会话、工具授权、回合调度、v4 写入和 Node 宿主的进程生命周期。原生模块直接在 Rust 内注册。选定共享宿主的 profile 由官方 Loader 在一个 Node Cordis 上下文装配。Cordis 管理 JS 插件的服务注入、Fiber、注册和卸载。Rust 在回合边界通过宿主适配层消费这些能力。选型以锁定的 DSH `0.2.2-rc.5`、commit `9c2670d3bce5275e0d1610272958121af87787bb` 以及 `@deepseek-ai/cordis@4.1.0` 为行为对照。[框架提案](0001-framework-direction.md) · [M0.1 基线与实测](../progress/m0.md#m01-基线与原包验证)

## 共享宿主验证切片

现有 R-83 管理宿主能用官方 Loader 挂载第三方插件。Rust 主回合由能力专用执行器装配，配置条目与实际可用工具之间已有实测差异。同一进程里的多套 Cordis Context 分别持有服务、会话对象和 hook。继续按能力启动进程有助于冷启动和隔离，却会使跨插件依赖和同步 waterfall 依赖额外的专用适配。[M0 插件装配评审](../progress/m0.md#m0-插件装配评审) · [性能优先范围](0004-m0-performance-first.md)

采用同一运行实例的共享 Cordis 宿主验证主回合接入。复用官方 profile 解析和包加载，明确各服务的所有者。在 Node 内执行 Cordis 注入和同步 `next()` 链。Rust 向共享宿主同步会话已提交前缀，只在拥有写入权的 Core 接受并提交授权事件。独立的 IPC 请求可逐步并行化，同一会话仍按 v4 游标提交。共享宿主的首批验证沿用单连接请求及回执顺序，工作流跨会话共享前需解决嵌套调用和取消的传输边界。

Rust Headless 先用现有 profile 和工具授权判断是否需要共享宿主。发行版原生路径直接运行 Rust。需要装配额外 Node 插件或解析 Cordis 工具时，启动一次共享宿主。相同的本地 Cordis 插件须能在官方 DSH 与 DSHR 中注册 `review_echo`，让模型看到同一工具定义，获得同一结果，并通过 `agent/pre-step` 在输入提交和模型请求前改写消息。用正常 `PATH` 统计子进程并核对插件行为。共享宿主按已装配的 `agent-loop` 决定驱动。[共享宿主约定](../spec/0001-runtime-and-compatibility.md#共享-cordis-宿主验证) · [验证任务 M0.3-02](../plan/m0-native-migration.md#共享-cordis-宿主验证)

第二批在共享宿主内按请求 ID 分流。独立请求各有取消信号及调用内回调序号，会话写入仍由 Rust 按步骤和工具调用顺序提交。Headless 依据原包工具对实际参数的并发声明派发。用真实工具回合验证反序完成、单独取消、两边的回调配对以及同会话顺序。专用兼容执行器继续使用协议 1。[C-15](../spec/0001-runtime-and-compatibility.md#共享-cordis-宿主验证) · [验证任务 M0.3-03](../plan/m0-native-migration.md#共享-cordis-宿主验证)

下一批让同一工作区的父子会话复用一个共享宿主。父子会话分别同步 v4 游标，释放一个会话的投影时保留其他会话及宿主。Rust 主模型接入 Cordis 的 `llm/stream`，并将驱动选择交给 profile。按模型流、父子会话和驱动替换分别对照官方 DSH。跨边界保留工具授权、取消和会话提交证据。[验证任务 M0.3-04](../plan/m0-native-migration.md#共享-cordis-宿主验证)

驱动由现有 Cordis profile 装配决定。标准 `agent-loop` 条目由 Rust 实现。禁用或替换该条目后，共享宿主通过原版 `ctx.agents` 使用已注册的工厂。Node 按 v4 游标提交批次，Rust 持有写句柄并确认检查点。替换工厂的验证从根 Headless 回合开始，复用该 profile 的模型和工具注册。

## 内核候选

| 项目 | 可复用能力 | 采用前验证 |
| --- | --- | --- |
| `dshbox/cordis-rs` | MIT。应用门面 `0.11.1`，`cordis-core` `0.6.1`。Rust 内核实现 Fiber、服务注入、作用域、事件和绑定到 Fiber 激活代次的清理，另有 Loader。 | v3 是重新设计过的 Rust API。核对类型化 `Service`、精确 realm、异步事件及替换策略如何映射到 DSH 的字符串服务名和同步 hook。它有自己的上游语义对照表，仍需和项目锁定的 DSH 版本做差分。[源码](https://github.com/dshbox/cordis-rs/tree/v0.11.1) · [语义对照](https://github.com/dshbox/cordis-rs/blob/v0.11.1/docs/v3-upstream-parity-ledger.md) |
| `arcships/rutis` | MIT。Rust 管理挂载和跨运行时服务，`rutis-bridge` 可直接使用已发布的 Cordis npm 包。上游测了凭据、文件、工作区等服务。`dsh-persona` 用例对照了撤销外部依赖、清理注册、恢复依赖和重新激活。 | 测试锁定 DSH `0.2.0-rc.1` 和 Cordis `4.0.4`。同一 Node Context 内的插件依赖仍由原版 Cordis 解析，类型化 Rust 挂载的支持平台写的是 Linux 和 macOS。核对普通插件行和类型化挂载在 Windows 上各自的覆盖。[挂载指南](https://github.com/arcships/rutis/blob/ad0f67e94fc7dfd614ecf40928bb27ec202f866b/docs/guide/cordis.en.md) · [原包对照测试](https://github.com/arcships/rutis/blob/ad0f67e94fc7dfd614ecf40928bb27ec202f866b/tests/e2e/tests/install/cordis.rs) · [npm 测试基线](https://github.com/arcships/rutis/blob/ad0f67e94fc7dfd614ecf40928bb27ec202f866b/node/baseline/package.json) |
| `redoop/cordis-rust` 与 `redoop/dsh-rs` | MIT。`cordis-rust` `0.2.1` 实现 Context、依赖驱动的卸载和恢复。`dsh-rs` `0.2.0` 用它组织会话、模型、工具及 Agent Loop，原生动态插件使用 C ABI。 | 可参考 Rust 化的端到端装配和原生插件契约。原版 JS 包在 Rust 监管下的运行仍需验证。[内核](https://docs.rs/cordis-rust/0.2.1/cordis/) · [Harness](https://docs.rs/crate/dsh-rs/0.2.0) |
| `zeokeel-cordis`、`eavae/cordis-rs` | 前者提供轻量 Rust 内核、依赖门控、事务式激活及逆序清理。后者用 Context 树、YAML、原生动态库和 HMR 组织插件。 | 可作为内核语义及原生装载的参照。公开示例覆盖各自的 Rust 插件形式。[zeokeel](https://github.com/zeokeel/zeokeel-cordis) · [eavae](https://github.com/eavae/cordis-rs) |

在 Windows x64、Rust `1.99.1` 上检出 `dshbox/cordis-rs` 标签 `v0.11.1`，提交 `0f720427c3f06ab9bcc43e7a5d2377b251c3b6b0`。用 `cargo test --locked -p cordis-core --test lifecycle_v3 --test service_v3 --test event_waterfall` 运行三组测试，分别通过 6、25、10 项。覆盖激活和失败回滚、服务发布与撤销以及 waterfall 分发。`rutis` 的原包结果来自其公开测试源码，待在本项目的 DSH 基线复验。[本机验证记录](../progress/m0.md#rust-cordis-内核预研)

## 原版 DSH 兼容参考

- **`arcships/rutis` 的 `crates/rutis-dsh`** 已实现两条可独立复用的路径。`dump-config` 在 Rust 中读取并合成 DSH profile，处理 YAML、分层补丁、嵌套 include、受限 `!!js` 和用户补丁持久化。仓库有与官方 `dsh-app-boot` 对照的测试。`up` 由 Rust 管理 Web 挂载和 Node 进程，并提供 Rust `aimux` 模型服务。启动时仍在 Node Cordis 中调用 `readProfilePatches` 和 `mountRootInclude`，由该 Context 管理官方 DSH 插件。无界面的 `agent` 挂载也使用上游 JS 会话、工具和 `agent-loop`。因此可优先评估 Rust profile 代码和桥接实现，逐个把插件激活及注销交给 Rust。[Profile 实现](https://github.com/arcships/rutis/blob/162291adbd091a7b0cd8443eff13ec83b81b14e8/crates/rutis-dsh/src/profile/mod.rs) · [Rust 入口](https://github.com/arcships/rutis/blob/162291adbd091a7b0cd8443eff13ec83b81b14e8/crates/rutis-dsh/src/bin/rutis_dsh.rs) · [Node 启动器](https://github.com/arcships/rutis/blob/162291adbd091a7b0cd8443eff13ec83b81b14e8/crates/rutis-dsh/dsh/launcher/boot.ts)
- **`rutis-dsh` 的基线和平台**。它自己的 npm 工程钉住 DSH `0.2.0-rc.2` 和 Cordis `4.0.4`。前表的 `0.2.0-rc.1` 是 `rutis` 通用原包用例的独立基线。`up`、Web 和 Agent 挂载为 Unix 构建目标，`dump-config` 的入口在该条件之外。`rutis-dsh` 的 Cargo 清单设置 `publish = false`，复用需从源码评估。[npm 清单](https://github.com/arcships/rutis/blob/162291adbd091a7b0cd8443eff13ec83b81b14e8/crates/rutis-dsh/dsh/package.json) · [Cargo 清单](https://github.com/arcships/rutis/blob/162291adbd091a7b0cd8443eff13ec83b81b14e8/crates/rutis-dsh/Cargo.toml) · [构建条件](https://github.com/arcships/rutis/blob/162291adbd091a7b0cd8443eff13ec83b81b14e8/crates/rutis-dsh/build.rs)
- **Tessivum** 在 Rust 中运行 Host、Agent、会话和工具，通过 Legacy Node Host 挂载现有 npm 插件。它的目标基线是 `0.1.0-rc.5`，兼容表对未桥接的 JS 对象身份和服务有明确边界。公开 `Cargo.toml` 还锁定了独立的 `tessivum-core` Git 修订，本次未能读取该核心仓库。适合参考领域桥接与逐项声明兼容。[兼容矩阵](https://github.com/wavetao2010/tessivum/blob/main/docs/PLUGIN_COMPATIBILITY.md) · [依赖清单](https://github.com/wavetao2010/tessivum/blob/main/Cargo.toml)
- **deepseek-harness-native（dshn）** 实现 Rust Context/Fiber 并保留完整官方 profile 的 Node 路径。作者的 P0 报告用 `0.2.1-rc.5` 和官方 `dsh-app-boot` 运行过原版 bundle。该路径中官方 Node Cordis 安排原版插件的生命周期，可作为原包行为对照。[源码](https://github.com/vicfei/deepseek-harness-native) · [P0 报告](https://github.com/vicfei/deepseek-harness-native/blob/main/docs/P0-spike-report.md)

上述公开实现为 Rust 内核、跨语言执行和原包兼容提供了各自的验证证据。早期预研以原版标题插件为样本，考察 Rust 侧的激活和撤销指令如何与 Node 内的 JS 对象身份和同步调用语义配合。

## M0.3 首个集成选择

首个兼容入口锁定 crates.io `cordis-core 0.6.1`，用其 Fiber 与类型化 service 决定 `session-title` 的启动、撤销和恢复。Node 执行锁定 npm 包，接收 Rust 发出的显式依赖装卸与插件激活指令，保留活的 JS `Session` 和同步 waterfall。这个入口使用与原版运行时相同的会话快照，改名事件由 Rust 按权威日志序号验证并落盘。其余 profile 解析及插件能力各自验收。[Rust 宿主](../../crates/plugin-host/src/lib.rs) · [锁定依赖](../../Cargo.lock) · [运行证据](../progress/evidence/m0.3/plugin-host-interop.json)

## 首个选型用例

先对照 `rutis-dsh` 的 Rust profile 合成与 M0.1 保存的官方 `headless` 配置。用 `0.2.2-rc.5` 比较条目、覆盖顺序和条件表达式，再确认哪些 profile 代码和差分测试可直接采用。[上游差分测试](https://github.com/arcships/rutis/blob/162291adbd091a7b0cd8443eff13ec83b81b14e8/crates/rutis-dsh/tests/profile_layers.rs) · [本项目基线](../progress/evidence/m0.1/headless-default.yml)

1. 先核对 `rutis` 的 Windows 进程传输和普通 Cordis 插件行。用锁定的 DSH 版本复现提供方缺失时挂起、就绪后激活、移除后清理、替换后只激活一次，并记录 Rust 观测到的服务所有者。用 `cordis-core` 作为原生生命周期对照。
2. 把原版 `@deepseek-ai/dsh-session-title@0.2.2-rc.5` 放入 Node 执行器，沿用 M0.1 的原包输入与断言。验收 Rust 能决定依赖门控、激活、撤销与重载。分别验证 JS 适配层对 `Service` 和 `ctx` 的支持，以及执行器里实际同步 hook 和同一 `Session` 实例的语义。
3. 对比基线与新宿主的事件及清理结果。测试原生模块与 JS 适配的服务查找、Node 崩溃后的撤销与重启，以及只装载 Rust 模块时的运行。动态服务名或同步调用映射受阻时记录实测缺口，再决定是否扩展适配层或选择另一内核。
