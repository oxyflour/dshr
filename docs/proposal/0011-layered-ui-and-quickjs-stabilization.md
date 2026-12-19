# QuickJS + React 统一渲染管线与通用宿主协议收敛

`P-0011` · `accepted`（进程内 JS 引擎选型与阶段 4 已由 [P-0012](0012-embedded-libnode-runtime.md) 替代，单轨 React 渲染、通用宿主协议收敛、`P-0008` 校准与缓存/双缓冲结论继续有效） · 2026-12-18（2026-12-19 修订） · [P-0001](0001-framework-direction.md) · [P-0007](0007-original-react-in-gpui.md) · [P-0008](0008-desktop-parity.md) · [P-0009](0009-desktop-runtime-ownership.md) · [P-0012](0012-embedded-libnode-runtime.md) · [M1.2](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件)

## 修订说明（2026-12-19）

2026-12-18 初版曾提出将 Tier 1/2 热路径迁回原生 `rok-ui`、Tier 3 保留 QuickJS 的三层方案。经 2026-12-19 代码评审与清理实测，当前业务界面已由锁定版 React Client 驱动（`0.3.0-rc.1`），双轨并存反而导致旧原生回退与托管渲染交替闪烁、并成倍增加同步维护成本。因此将本提案修订为 **「QuickJS + React 单轨渲染管线：清理旧原生回退 + 7 类桥接收敛为通用宿主协议 + 持续性能优化」**，保留初版中已落地的阶段 1 稳定化措施与 `P-0008` 门禁校准。

## 背景与问题

在 `P-0007` 与 `P-0009` 确立单进程架构后，桌面同时面临三类压力：

1. **历史双轨叠加**：P-0006 遗留的原生回退 UI 未在切到 P-0007 后移除，首帧在途时先画原生分支再切回 React 树，既引入闪烁也掩盖了真实状态边界。
2. **7 类专用 Rust 桥接膨胀**：`react_approval`、`react_composer`、`react_input`（含 `react_controls`）、`react_questions`、`react_tool_cards`、`react_trajectory`、`react_workspace` 合计约 1.68 万行，各自重复维护 worker 通道、`serial` 隔离、`FocusHandle` / `ScrollHandle` / `PopupAnchor` / `TextField` 状态表、`Surface` 组装与约 **100 个专用 `Frame` 枚举变体**（其中 `react_tool_cards.rs` 占 42 个、`react_workspace.rs` 含 14 个变体且 `Action` 又拆出大量子变体），每次接入新扩展仍需 Rust 与 JS 两侧联动。
3. **QuickJS 运行时开销**：7 个客户端各自持有独立 QuickJS `Context` 并重复加载 `react-embedded.bundle.js` 与基础样式表，`syntax` 与 UI 曾共用单线程、同步 GC 与跨帧样式缓存失效曾加剧切会话卡顿。

## 方案

### 1. 架构边界与单轨定位

- **业务界面统一走 QuickJS + React → GPUI**：遵守 [P-0009](0009-desktop-runtime-ownership.md) / [S-0001 D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) 单进程约束，由进程内 QuickJS 线程运行锁定版原包 React Client（当前基线 `0.3.0-rc.1`），经 [react_host.rs](../../crates/desktop/src/react_host.rs) 直渲到 GPUI `div()` / `anchored()`。
- **Rust 侧收敛为原生壳与原子叶节点**：仅保留窗口框架、Windows 自定义标题栏、虚拟列表、`rok-ui` 提供的原生 IME `Input`/`Textarea`/`Tooltip`/主题/焦点陷阱、被 React 树复用的 Markdown/公式/高亮叶节点、右侧原生文件树与 `vt100` 手动终端、子智能体侧栏（`child_panel.rs`）及 CEF/Kurogane 兜底。
- **不做 React → `rok-ui` 高层组件映射**：不把 React 的 `<button>` 或弹层强行映射到 `rok-ui` 的 `Button` / `DropdownMenu` / `Dialog` / `Popover` / `Select`，避免与原版 CSS Modules 冲突及引发双状态源竞态；也不再保留第二套业务原生回退 UI。
- **`P-0008` 对照门禁校准**：门禁重心保持为「交互行为等价 + 关键布局几何（不重叠、不截断、弹层定位正确、焦点可达）」，停止在 `react-css.mjs` 中为追逐浏览器抗锯齿或全图 3% 像素容差持续扩写专有 CSS 兼容规则。

### 2. 四阶段实施路线

#### 阶段 1 · QuickJS 管线稳定化（`M1.2-QJS-01`，`done`，2026-12-18）

- **线程隔离与空闲 GC**：将 `mode == "syntax"` 拆至独立进程内线程 `dshr-js-syntax`；移除 `show`/`hide` 同步全堆 `run_gc()`，改为 500 ms 空闲防抖 GC。
- **修复 `react-css.mjs` 跨帧缓存**：以浅层标量对比缓存 `currentEnvKey()`；用按值签名索引 `evalCacheByVarSig` 替代随对象引用失效的 `WeakMap`。
- **固定控件双缓冲防闪烁**：同主题切会话时，`ReactComposer` 与 `ReactInput` 保留过渡视觉树（严格按 `serial` 隔离测试探针与交互事件），等新 `serial` 首帧返回后原子替换。
- **`ReactToolCards` 近期会话视觉缓存**：按精确 `TranscriptScope` 缓存最近 4 个会话的只读纯展示卡片（上限 64 张/会话），收到新 `serial` 活卡片前以指纹校验复用；DOM-diff 补丁减少整树重传。

#### 阶段 2 · 清理历史原生回退 UI（`M1.2-QJS-02`，`done`，2026-12-19）

- 删除 P-0006 遗留的原生左栏、原生输入栏外壳、原生用户/助手消息气泡与操作条、`ActivityCard`、原生统计栏、原生轮次导航、原生侧栏搜索、`workspace_open_control` 等双轨回退代码（删除 `message_actions.rs`，19 个文件 `+318 / -3,117`，净删 2,799 行）。
- 区分“托管渲染不可用”与“异步首帧尚未到达”，托管模式下不再先画结构不同的原生分支再闪回 React 树。

#### 阶段 3 · 7 类 `react_*.rs` 桥接收敛为通用宿主协议（`M1.2-QJS-03`，`done`，2026-12-19）

已将分散在 7 个桥接模块中的重复宿主逻辑收敛为通用协议（[react_protocol.rs](../../crates/desktop/src/react_protocol.rs) 与 JS `host.invoke` / `host.invokeRequest` / canonical `reply` / `cancel`），后续新增插件不再向专用 `Frame` 枚举追加变体：

1. **通用宿主实例与渲染原语**：抽取统一的 `HostedClient`（含 `ensure_started` / `ensure_started_batched`）与 `HostedSurfaceState`，集中管理 worker 生命周期、`serial` 世代隔离、`show`/`hide`/`appearance`、同主题过渡缓冲、错误态、`FocusHandle` / `ScrollHandle` / `PopupAnchor` / `TextField` 注册表与键盘路由；将重复的 `Frame` / `Patch` / `Card` / `Focus` / `Scroll` / `Copy` / `External` / `Error` 合并为统一协议帧。
2. **通用服务 RPC 协议**：将分散的业务指令收口为统一信封：
   - `Invoke { serial, request, service, method, params }`
   - `Cancel { serial, request }`
   - `Reply { serial, request, result }`
   由各宿主模块按服务路由表（`approval`、`trajectory`、`questions`、`composer`、`input`、`workspace`、`tools`、`cordis`、`fileMenu`、`filePreview`、`quote`、`feedback`）分派至 Rust Core 与桌面服务。
3. **四批次全部完成**：
   - **批次 A（小体量、低风险，`done`）**：`react_approval`、`react_trajectory`、`react_questions`。
   - **批次 B（输入域，`done`）**：`react_composer`、`react_input` + `react_controls` + `input_core`。
   - **批次 C（工作区与侧栏，`done`）**：`react_workspace`（删除 14 变体 `Frame`、`appResult`/`cancelSearch`/`cancelPanelRequest`）。
   - **批次 D（消息区与工具卡，`done`）**：`react_tool_cards`（删除 42 变体 `Frame`、`presentedFileResult`/`fileMenuResult`/`filePreviewResult`/`imageDragResult`/`cancelPresentedFile`）。
   全部 JS 兼容测试、Rust 单测、6 项嵌入式 QuickJS 集成测试与 Windows 开发构建通过，零代码警告且未新增任何用户可配置入口。

#### 阶段 4 · 共享 QuickJS 运行时与深度性能优化（`M1.2-QJS-04`，`superseded`，已由 `P-0012` / `M1.2-NODE-01` 替代）

- 原规划的共享 QuickJS Context 优化已被 [P-0012](0012-embedded-libnode-runtime.md) 的共享 `dshr-node-ui` / 独立 `dshr-node-syntax` 内嵌 `libnode.dll` 运行时直接替代（移除 `rquickjs` 与 QuickJS polyfill）。
- 后续仍可独立评估裁剪 `crates/desktop/Cargo.toml` 中已不再使用的 `rok-ui` features（`dropdown-menu`、`popover`、`select`）。

## 取舍与已知边界

采用 QuickJS + React 单轨路线需明确接受并持续监控以下 4 项结构性边界：

1. **无 JIT 解释器与跨线程序列化性能天花板**：优化可显著缓解卡顿，但理论上限仍低于纯原生确定性帧率与内存。
2. **自研 DOM/CSS 模拟对上游大版本升级的耦合**：`react-css.mjs` 与 SHA-256 锁定的 110 个上游内部 `lib/client.js` 仍随上游架构变动需要集中适配。
3. **异步跨线程交互复杂度**：弹层定位、焦点环、快捷键仲裁、IME 组合态、拖拽与文本引用依赖异步回执与 `serial` 世代隔离，须持续依赖隐藏窗口回归守门。
4. **单项逃生阀**：若后续个别高频热路径仍未达到性能基线，再依据同机基准数据单项评审是否迁回原生，而非预先重写整套界面。

## 后继提案说明（2026-12-19）

本提案中涉及 QuickJS 运行时承载与阶段 4 的部分已由 [P-0012 内嵌 libnode 运行时](0012-embedded-libnode-runtime.md) 替代（进程内 UI 与语法高亮统一迁移至 `dshr-embedded-node` + `libnode.dll`，移除 `rquickjs` 与 QuickJS polyfill）。本提案确立的单轨 React 渲染、阶段 2 原生回退清理、阶段 3 通用宿主协议收敛、`P-0008` 对照门禁校准以及 `M1.2-QJS-01` 中的 `react-css.mjs` 跨帧缓存、`Composer`/`Input` 同主题过渡帧保活与 `ReactToolCards` 只读视觉缓存继续保留并生效。
