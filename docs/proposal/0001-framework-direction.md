# Rust Agent Framework 与 DSH 插件兼容路线

`P-0001` · `draft`

用 Rust 实现 Agent Core，用 GPUI 和 rok-ui 构建桌面应用。框架接入 DeepSeek Harness（DSH）插件，同时提供 Rust 原生模块，让同一项能力能按发布节奏从上游实现逐步迁移到原生实现。[运行时规格](../spec/0001-runtime-and-compatibility.md) · [开发计划](../plan/roadmap.md)

## 上游基础

DSH 通过 Cordis 加载插件。插件可以依赖注入的服务、订阅事件并随生命周期清理资源。发布时，bundle 在包清单中声明补丁，有序叠加到 profile，且可以声明支持的 DSH 版本范围。[DSH 插件入门](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/user/develop/basic/index.md) · [DSH 插件发布](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/user/develop/basic/publish.md)

官方 Desktop 运行完整的 DSH Web 应用。其 Web Client 用独立的客户端插件图及 Slots 挂载 React UI，因此桌面前端兼容需要解决组件挂载、上下文和事件交互。rok-ui 提供基于 GPUI 的 Rust 组件，选型验证应锁定两者的依赖组合。[DSH Desktop](https://github.com/deepseek-ai/deepseek-harness/blob/master/apps/desktop/README.md) · [DSH Web Client](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/subsystems/web-client.md) · [rok-ui 包文档](https://docs.rs/crate/rok-ui/0.9.2)

## 建议的运行边界

- **Rust Core** 负责 agent loop、模型流、会话、工具调度、权限决策和事件日志，CLI 与 Desktop 共用一套命令和事件模型。会话和一次工具调用各有唯一的状态写入者。
- **DSH 兼容宿主** 是独立的 Node.js 子进程。启动锁定的 Cordis 运行环境，复用上游的包解析、配置叠加与插件生命周期，通过版本化的本地 IPC 接入 Rust 能力。Cordis 进程内保留同步回调和 JS 对象身份。跨进程调用采用明确的异步请求、结果与事件。
- **GPUI Desktop** 用 rok-ui 实现工作区、会话、输入区和设置等产品界面。在主流程、导航和交互结果上对齐目标版 DSH Desktop，采用项目自己的视觉样式。对依赖 React 或 DOM 的插件，先验证受限 Web 承载与上下文注入。需要与 Web Slot 一起运行的插件可以通过明确的兼容入口使用经过验证的 Web 客户端上下文。
- **Rust 原生模块** 在 M0 以内置 crate 接入工具或服务注册表，在 M2 稳定模块规范。建议 v1 支持外部 Rust 后端以进程协议发版，rok-ui 视图由可信 crate 与 Desktop 一起编译注册。独立安装的后端通过数据和命令接口与视图通信。

同一能力在同一 profile 中选定一个生效实现，Rust 实现与上游实现共用验收用例。Rust 原生版按能力逐项切换，回退入口保留在迁移期。Rust ABI 缺少稳定性保证，因此独立发布的后端以 IPC 协议为兼容边界。[Rust Reference](https://doc.rust-lang.org/reference/items/external-blocks.html)

## 首轮验证要回答的问题

| 问题 | 决定时间与证据 |
| --- | --- |
| 首个支持哪版 DSH，哪些插件随安装包交付 | M0.1 固定同一发布线的 tag、commit、CLI 包和 Desktop 构建。按实际安装包与 profile 记录默认启用、满足条件时启用、随包提供但默认关闭的插件，以及需另行安装的官方插件。 |
| 哪些 Cordis 交互可以映射到 Rust | M0.1 实测依赖注入、动态注销、同步 hook 和会话事件。对依赖同进程对象或同步控制流的插件记录适配路径与影响。 |
| 默认桌面插件如何提供 Web 前端 | M1.1 用实际后端与前端配对插件验证独立面板及会话内扩展。根据测试确定每项能力的宿主与验收入口。 |
| 哪些原生模块需要独立于桌面发版 | M2.1–M2.2 用一项独立后端和一项 rok-ui 视图验证 v1 形态。若独立发版的桌面视图是硬性要求，在批量迁移前更新模块规范和发布计划。 |

发布优先级暂按 Windows x64 排定。M1 初期验证 macOS 的 GPUI 构建，发布平台以实测和里程碑范围评审为准。
