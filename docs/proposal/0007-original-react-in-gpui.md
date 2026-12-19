# 原版 React Client 直渲 GPUI

`P-0007` · `accepted` · 2026-12-06 · [前一方案](0006-native-desktop-client-ownership.md) · [D-06](../spec/0001-runtime-and-compatibility.md#d-06-原版-react-client-直渲-gpui)

优先保持锁定版 DSH 的 Client 包、React 组件、注册和交互逻辑。GPUI 主窗口为内置插件提供 React 渲染入口。第三方 Web 界面由现有 Kurogane 按需承载。验收基线为 `dsh-v0.2.2-rc.5`，commit `9c2670d3bce5275e0d1610272958121af87787bb`。

复用 GPUIX 的 React reconciler 与自定义 renderer 契约。DSHR 宿主接收 `applyBatch` 提交并渲染 GPUI 子树，将输入按节点和会话作用域回传。GPUI 和 rok-ui 共用当前主窗口和事件循环。原版 Client 继续负责 Cordis 注册、Slot 匹配、界面状态和交互，通过同一会话和 Desktop profile 调用已有 Host 服务。宿主集中适配共享 primitives、样式、焦点和 IME，以及插件直接调用的 ReactDOM portal 和 DOM 接口。

GPUIX 的桌面 `render()` 自带原生窗口。隔离试验用它的 Windows DirectX 测试根验证原组件，同时用自定义 `applyBatch` 及 `handleGpuixEvent` 验证可由宿主接管的边界。主窗口接入以 [自定义 renderer 接口](https://www.gpuix.dev/#usage) 为参照，以现有 GPUI 版本和真实会话实测为准。

先验证真实工具审批的同窗渲染、鼠标及键盘应答、切换与撤回。随后复用同一宿主接口验证 `/`、`@`、模型、权限、计划审阅和提问。待验证项包括锁定 CSS Modules 的样式映射、portal 的层级与定位、React 与 GPUI 的焦点和 IME、插件启停与请求清理，以及原版服务的跨会话作用域。

2026-12-12 补充。运行时边界由 [P-0009](0009-desktop-runtime-ownership.md) 接替，保留本文的交互目标及历史决策。

2026-12-18 补充。后续三层 UI 分层（Tier 1/2 原生 `rok-ui`、Tier 3 QuickJS 兼容层）及 QuickJS 切会话管线稳定化见 [P-0011](0011-layered-ui-and-quickjs-stabilization.md)。

2026-12-19 修订。[P-0011](0011-layered-ui-and-quickjs-stabilization.md) 已收敛为 QuickJS + React 单轨渲染管线：完成旧原生回退 UI 清理（`M1.2-QJS-02`），后续将 7 类专用 `react_*.rs` 桥接收敛为通用宿主协议（`M1.2-QJS-03`）并推进共享运行时性能优化（`M1.2-QJS-04`）。
