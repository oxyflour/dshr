# 三层桌面 UI 分层与 QuickJS 管线稳定化

`P-0011` · `accepted`（进程内 JS 引擎选型已由 [P-0012](0012-embedded-libnode-runtime.md) 替代，三层 UI 分层、P-0008 校准与缓存/双缓冲结论继续有效） · 2026-12-18 · [P-0001](0001-framework-direction.md) · [P-0007](0007-original-react-in-gpui.md) · [P-0008](0008-desktop-parity.md) · [P-0009](0009-desktop-runtime-ownership.md) · [P-0012](0012-embedded-libnode-runtime.md) · [M1.2](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件)

## 背景与问题

在 `P-0007` 与 `P-0009` 确立单进程架构后，桌面同时承担两个相互冲突的压力：

1. **高频热路径卡顿与闪烁**：`syntax` 高亮编译与 7 类内置 React Client 共用单一 `dshr-js-ui` 线程；每次 `show`/`hide` 触发全堆同步 `run_gc()`；`react-css.mjs` 的 `WeakMap` 缓存因每帧新建变量对象而跨帧失效；切会话时先清空 `ReactComposer`/`ReactInput`/`ReactToolCards` 旧树再异步回填，导致底部输入控件闪烁、消息区先画原生回退再被 React 卡片替换。
2. **上游快迭代带来的 Rust 同步债**：DSH 上游版本迭代快（如 `0.2.2-rc.5 → 0.3.0-rc.1` 发生协议、包名、注册表与 React 19 调整）。若在 M2 中把全部上游插件页面 1:1 重写为硬编码 Rust + `rok-ui` 视图，并在 `react-css.mjs` 中无限追逐浏览器逐像素对齐，将导致重复劳动与高昂同步维护成本。

## 方案

采纳 **三层 UI 分层架构 + 阶段 1 QuickJS 管线稳定化**：

### 1. 三层 UI 分层与原生迁移准入闸门

| 层级 | 职责范围 | 承载方式 | 同步上游策略 |
| --- | --- | --- | --- |
| **Tier 1 · 原生稳定热路径** | 窗口壳、侧栏工作区与会话树、虚拟消息流、Markdown/原生代码高亮/Diff/公式、基础消息气泡、输入栏壳/附件/队列、审批与提问壳、文件/图片/PDF 预览、手动终端 | **GPUI + `rok-ui`** | 回归 `P-0001`：流程与状态对齐，采用项目自有稳定视觉样式，不依赖 DSH 内部 React 组件树或 CSS Modules 哈希类名。 |
| **Tier 2 · 元数据 / Schema 驱动原生层** | 通用工具调用卡、Schema 驱动设置表单、斜杠命令与 `@` 引用列表、快捷键速查、会话统计 | **GPUI + `rok-ui` 通用渲染器** | 由声明式 Schema 与标准化 Projection 驱动，不针对单个插件硬编码专用 Rust 视图。 |
| **Tier 3 · 快变 / 重生态兼容层** | 插件管理与市场、账号、Agent 预设复杂配置、自动化任务管理页、Agent Teams 任务板、MCP 高级配置、Office/Document 工具、PTC/Workflow、动态 Cordis Client | **轻量化 QuickJS + 按需 Node 执行器** | 移出主消息流与切会话热路径，直接运行锁定发行包原包，随 `tools/uc/` 升级索引即可。 |

**原生迁移准入闸门**：一项能力仅在同时满足「处于高频热路径（冷启动、切会话、每轮对话、流式渲染）」且「上游契约已稳定或可抽象为 Tier 2 通用协议」时，才迁入 Rust / `rok-ui`；上游新增或实验性功能默认通过 Tier 2 / Tier 3 即日可用。

### 2. `P-0008` 对照门禁校准

`P-0008` 门禁重心校准为「交互行为等价 + 关键布局几何（不重叠、不截断、弹层定位正确、焦点可达）」，停止在 `react-css.mjs` 中为追逐浏览器抗锯齿或全图 3% 像素容差持续扩写专有 CSS 兼容规则。

### 3. 阶段 1：QuickJS 管线稳定化（M1.2-QJS-01）

在保持 `P-0009` / `S-0001 D-07` 单进程及进程内 JS 运行时约束的前提下，立即落地四项定向修复：
- **线程隔离与空闲 GC**：将 `mode == "syntax"` 拆至独立进程内线程 `dshr-js-syntax`；移除 `show`/`hide` 同步全堆 `run_gc()`，改为 500 ms 空闲防抖 GC。
- **修复 `react-css.mjs` 跨帧缓存**：以浅层标量对比缓存 `currentEnvKey()`；用按值签名索引 `evalCacheByVarSig` 替代随对象引用失效的 `WeakMap`。
- **固定控件双缓冲防闪烁**：同主题切会话时，`ReactComposer` 与 `ReactInput` 保留过渡视觉树（严格按 `serial` 隔离测试探针与交互事件），等新 `serial` 首帧返回后原子替换，禁止先清空再异步冒出。
- **`ReactToolCards` 近期会话视觉缓存**：按精确 `TranscriptScope` 缓存最近 4 个会话的只读纯展示卡片（上限 64 张/会话），在收到新 `serial` 活卡片前以指纹校验复用，消除 A ↔ B 来回切换时的原生回退闪烁。

## 后继提案说明（2026-12-19）

本提案中涉及 QuickJS 运行时承载的部分已由 [P-0012 内嵌 libnode 运行时](0012-embedded-libnode-runtime.md) 替代（进程内 UI 与语法高亮统一迁移至 `dshr-embedded-node` + `libnode.dll`，移除 `rquickjs` 与 QuickJS polyfill）。本提案确立的三层桌面 UI 分层架构、`P-0008` 对照门禁校准以及 `M1.2-QJS-01` 中的 `react-css.mjs` 跨帧缓存、`Composer`/`Input` 同主题过渡帧保活与 `ReactToolCards` 只读视觉缓存继续保留并生效。
