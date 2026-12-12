# M1 桌面启动决策

`P-0005` · `accepted` · 2026-12-01 · [框架提案](0001-framework-direction.md) · [运行时规格 D-01、D-02](../spec/0001-runtime-and-compatibility.md#验收要求) · [M1 计划](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件)

2026-12-05 补充启动决策。Windows 将桌面和 CLI 合为一个 `dshr.exe`。无参数和顶层 `--profile desktop` 进入 GPUI。该命名入口是 DSHR 扩展。CLI 使用控制台子系统，Windows 11 24H2 起由应用清单处理资源管理器启动时的控制台分配。CEF 在首次打开插件管理或会话右栏时加载。[C-12、D-01 与 D-02](../spec/0001-runtime-and-compatibility.md#验收要求)

2026-12-05 采纳同窗承载。下表原有独立兼容窗口方案由同一个 Kurogane 浏览器和常驻原版 Web Client 替代。插件管理、设置、自动化和会话扩展在 GPUI 主窗口内复用原版导航。会话切换由宿主绑定，原版终端标签和 Shell 保留。完成安装版逐入口验收后移除 WebView2 依赖。[D-02、D-03](../spec/0001-runtime-and-compatibility.md#验收要求)

## 启动条件

M0 R-83 已通过 Windows x64 验收，启动评估复跑了离线试用流程。现有 Core 提供回合、通知、取消和审批回调，模型、工具与 profile 的部分装配仍在 CLI 入口。桌面从 `M1.1` 开始提取可复用的装配与会话命令入口，并验证长驻状态、订阅和恢复。[M0 验收](../progress/m0.md#m0-windows-x64-验收) · [M1 启动检查](../progress/m1.md) · [Core 回合接口](../../crates/agent-core/src/agent.rs) · [CLI 装配入口](../../crates/agent-core/src/cli.rs)

沿用 Windows x64 首发、macOS 验证 UI 构建的计划。当前 Core crate 受 `cfg(windows)` 约束，macOS 的 UI 构建验证使用独立的 UI 探针或测试数据。官方对照固定 `dsh-v0.2.2-rc.5`、commit `9c2670d3bce5275e0d1610272958121af87787bb`，CLI 包 `@deepseek-ai/dsh@0.2.2-rc.5` 与 Windows x64 Desktop `0.2.2-rc.5`。[锁定版元数据](../progress/evidence/m0.1/baseline.json) · [Core 平台约束](../../crates/agent-core/src/lib.rs)

## 已确认的决策

| 决策 | 采纳方案 | 备选方案与取舍 |
| --- | --- | --- |
| D-02 插件入口 | GPUI 和 rok-ui 承载 D-01 主流程。会话扩展可从原生会话打开独立的兼容面板或窗口，沿用同一工作区、会话和权限状态，并完成原包完整交互。 | 逐项在原生消息列表或输入区嵌入 React 扩展会增加布局、焦点和生命周期适配。只有兼容入口无法完成的工作流才进入专用适配评估。 |
| Core 生命周期 | 桌面进程内运行 Rust Core，后台执行模型、工具和 I/O。CLI 和桌面复用同一命令与事件逻辑，Rust 持有会话、写入和授权状态。 | 独立 Rust 服务适用于桌面完全退出后继续执行任务或 CLI 操作桌面运行中的会话。这两项可以后置。 |
| 官方数据导入 | DSHR 使用自己的数据目录和插件 profile。需要迁移时显式导入官方会话副本，按数据版本校验源会话及所需对象。 | 直连官方数据目录需要额外验证双向写入、并发所有权、迁移和回退。副本导入可以复用 M0 已验证的日志读取与迁移能力，Desktop 附件和关联会话仍需实测。 |

## M1.1 待验证事项

1. **窗口与输入。** 从 GPUI `0.2.2` 和 rok-ui `0.9.2` 开始验证，依据 Windows x64 的窗口、GPU 渲染、DPI 缩放和中文输入法组字与提交结果锁定依赖。另留存 macOS UI 构建结果。[rok-ui 依赖声明](https://docs.rs/crate/rok-ui/latest)
2. **会话接口。** 用脚本化模型验证桌面发起回合、流式展示、停止、工具审批、切换会话与重开恢复。定义持久事件的快照、序号与补读，以及瞬态审批请求的生命周期。验证切换期间的迟到事件与单写者冲突。[R-01](../spec/0001-runtime-and-compatibility.md#验收要求) · [会话写入锁 SL-04](../spec/0002-session-log.md)
3. **插件承载。** 以 WebView2 为 Windows 候选，启动锁定的 Web Client 和一组真实 Host／Client 插件。可先试 `permission-presets` 与 `ui-permission-presets`，检查输入区 Slot 能否读取并变更同一 Rust 会话的权限。再验证切换会话、禁用和卸载、断线恢复，以及失效请求和外部导航无法调用本地桥接。官方 Client 依赖 React Slot、会话上下文以及 Host Remote 的快照和增量。探针需记录必要的控制器、Desktop 专用能力及适配范围。[锁定版 Desktop 启动链](https://raw.githubusercontent.com/deepseek-ai/deepseek-harness/9c2670d3bce5275e0d1610272958121af87787bb/apps/desktop/README.md#application-overview) · [Web Client 数据路径](https://raw.githubusercontent.com/deepseek-ai/deepseek-harness/9c2670d3bce5275e0d1610272958121af87787bb/docs/subsystems/web-client.md#data-paths) · [权限预设 Client](https://raw.githubusercontent.com/deepseek-ai/deepseek-harness/9c2670d3bce5275e0d1610272958121af87787bb/packages/client/ui-permission-presets/README.md)
4. **Desktop 随包图。** 用锁定安装包及生效的 Desktop profile 建立 Host／Client 清单，覆盖默认、条件启用及随包手动启用能力。标出 Electron 专用桥接和平台条件，逐项给出原包、原生适配或待验证入口，供 `M1.3` 冻结验收清单。[锁定版 Desktop 打包与 profile](https://raw.githubusercontent.com/deepseek-ai/deepseek-harness/9c2670d3bce5275e0d1610272958121af87787bb/apps/desktop/README.md#installation-ownership)

M1.1 通过后，根据实际插件图、桥接工作量和运行时分发方案复估路线图的 5–7 周。若代表插件需要运行第二套会话或权限状态才能交互，先评审专用适配的成本及对 D-02 的影响，再确定 M1.3 实施范围。桌面性能以同机官方 Desktop 的冷启动、空闲进程树内存、长历史流式渲染及工具派发建立基线。[性能验收口径](../plan/roadmap.md#性能验收口径)

2026-12-12 补充。运行时边界由 [P-0009](0009-desktop-runtime-ownership.md) 接替，保留本文的交互目标及历史决策。
