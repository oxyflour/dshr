# 全量 DSH 插件定义 UI 与原生原子叶节点收口

`P-0013` · `accepted` · 2026-12-19 · [P-0001](0001-framework-direction.md) · [P-0007](0007-original-react-in-gpui.md) · [P-0008](0008-desktop-parity.md) · [P-0009](0009-desktop-runtime-ownership.md) · [P-0011](0011-layered-ui-and-quickjs-stabilization.md) · [P-0012](0012-embedded-libnode-runtime.md) · [S-0001](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [M1.2](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件)

## 背景与问题

在 `P-0011` 与 `P-0012` 完成单轨 React 渲染、通用宿主协议收敛（`M1.2-QJS-03`）和内嵌 `libnode.dll` 迁移（`M1.2-NODE-01`）之后，桌面端仍遗留三类结构性债：

1. **左侧栏、会话头与右侧栏仍由 Rust 拼装或局部覆写**：
   - `Conversation::sidebar` 手工拼装 4 个独立 seat，`react-sidebar-navigation.mjs` 硬编码 `DSHR` 品牌并剥离 `.wtg9ga_scrollRegion` / `.wtg9ga_footArea`；
   - `react-sidebar-settings.mjs` 屏蔽 `ui-settings-account` 与 `ui-account-notifications`，将设置入口强行覆写为 `⋯ 更多`；
   - `Conversation::session_header_tabs` 用硬编码 GPUI `div` 绘制“对话 / 轨迹”Tab，`react-subagent-catalog.mjs` 与 `react-job-list.mjs` 绕过 `ui-session-panel` 手写下拉菜单；
   - 右侧栏（`workspace_panel.rs`、`child_panel.rs`、`react_review.rs`）几乎整块绕过 `ui-sidebar-right` / `ui-dockkit` / `ui-sidebar-files` / `ui-sidebar-terminal` / `ui-sidebar-browser` / `ui-subagent`。
2. **启动期重复开销**：每个 React 客户端各自调用 `createReactHost` 并通过 FFI 重复读盘/校验 1.65 MB `ui-primitives`、`Archive::open()` 重复校验 5.08 MB `desktop-runtime.json`，每个客户端各自运行 12 次 `vm.runInNewContext`，启动期预载 `ui-chat` 额度提示并触发双次注册表枚举与 eager `--internal-node-worker` 模型探测。
3. **长会话滚动与设置回退债**：`Conversation::render()` 每帧重建工作区/输入区/工具卡 JSON 快照并深比对、扫描全部 128 张卡片的 portal；`CARD_CACHE = 128` 淘汰与 Rust 视觉缓存耦合造成 0px 塌缩与跳动；`InlineFlow` / `math_prose` 对中文按 `unicode_linebreak` 逐字拆分；`code_highlights` 每帧重算 SHA-256 且 FIFO 淘汰、未批量 `notify()`；`react-config-contributions.mjs` 用通用 `formContribution` 替代部分上游设置表单。

## 方案

将所有业务界面布局与交互全面收口至锁定版上游 DSH React Client 插件（当前开发基线 `0.3.0-rc.1`），Rust/GPUI 仅保留操作系统宿主壳与原生原子叶节点：

- **删除/移交插件**：左侧栏拼装与 `DSHR`/`更多` 硬编码覆写、会话头 Tab 与手写子代理/作业菜单、全局三栏布局状态（`LeftSidebar`）、右侧栏业务面板壳（`workspace_panel.rs`、`child_panel.rs`、`react_review.rs`）、通用 `formContribution` 设置回退。
- **保留为 OS 宿主壳与原子叶节点**：
  - Windows 自定义标题栏、窗口按钮、应用/编辑菜单与关于弹窗（`titlebar.rs`）；
  - 系统原生文件/目录选择器、单实例锁；
  - Windows 中文 IME 原生 `Input`/`Textarea` 叶子；
  - `Markdown`/代码高亮/公式渲染叶子（`markdown_view.rs` + `code_highlights.rs`）；
  - GPUI 原生虚拟化 `List` 容器原语；
  - `vt100` 终端画布叶子、隔离 CEF `SidebarWebView` 网页视口叶子、WinRT PDF 页图栅格化叶子。

### 三阶段实施路线

1. **Phase 1（`M1.3-UI-01`）**：共享已校验 `Archive` 单例与字节缓存；JS 共享资源/基础 CSS/无状态 primitives/`vm.Script` 编译缓存；清理启动热点（预热 `UI_RUNTIME`、消除双次注册表扫描、移除启动期 eager 模型子进程、懒加载 `ui-chat` 额度提示）；恢复统一 `ui-sidebar` 树（接入 `ui-brand-official`、`ui-settings-general`、`ui-settings-account`、`ui-account-notifications`）；接入 `ui-session-panel` 与 `ui-conversation` `conversation.session.header` 并删除 Rust `session_header_tabs`。
2. **Phase 2（`M1.3-UI-02`）**：补齐 `react_host.rs` 窗口级指针捕获、`Geometry` 自动测量、`matchMedia`/resize 响应式事件；接入 `ui-layout` + `ui-responsive` 与完整右侧栏（`ui-sidebar-right`、`ui-dockkit`、`ui-sidebar-files`、`ui-sidebar-terminal`、`ui-sidebar-browser`、`ui-subagent`、`ui-deliverables`、`ui-sidebar-documentpreview`），重型画布走 `nativeSlot` 叶子；删除 `workspace_panel.rs`、`child_panel.rs`、`react_review.rs` 中的业务 UI 壳。
3. **Phase 3（`M1.3-UI-03`）**：为宿主增加 GPUI 原生虚拟列表原语；用脏版本号解耦 `Conversation::render()` 的每帧全量 JSON 同步；分离 JS 活卡片预算与 Rust 视觉缓存并保留行高避免 0px 塌缩；优化 `InlineFlow` 与 `math_prose` 为行级排版；`code_highlights` 预计算摘要、改用 LRU 并批量 `notify()`；补齐剩余服务让真实上游设置插件替代 `formContribution`。

## 约束与取舍

- **运行时边界不变**：严格遵守 [P-0009](0009-desktop-runtime-ownership.md) 与 [S-0001 D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界)，单 `dshr.exe` 启动，进程内 `dshr-node-ui` + `dshr-node-syntax`，禁用独立 React Worker、官方 DSH Host 或用 CEF 承载内置 UI。
- **隔离边界不变**：`vm.Script` 只共享编译后的字节码，每个宿主实例仍拥有独立沙箱、`document`、`dom`、`modals`、`current` 与 `StyleEngine`。
- **零新增配置入口**：不新增任何配置文件字段、CLI 参数、环境变量或面向用户的插件配置项。
- **M2 影响**：如采纳本终态，M2 方向相应收敛为「Rust Agent Core + GPUI 轻量渲染器/原子叶节点 + 上游 DSH React 插件生态」，而非再以 `rok-ui` 重写官方业务界面。

## 验收要求

- `runtime-boundary.test.mjs`、`react-css.test.mjs`、`react-slots.test.mjs`、`react-runtime.test.mjs`、`react-workspace.test.mjs`、`react-composer.test.mjs`、`react-tool-cards.test.mjs`、`react-host-neighbors.test.mjs`、`check-embedded-react.mjs` 通过。
- `cargo test --locked -p dshr-desktop --bin dshr` 与 `cargo build --locked -p dshr-desktop --bin dshr` 零错误零警告。
- 按 Phase 1 / Phase 2 / Phase 3 在 [M1 进度](../progress/m1.md) 追加实际修改、验证命令与结果。
