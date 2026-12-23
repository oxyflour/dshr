# 独立 CSS Layout 模块（路线 1：复用 Taffy 0.9.0）

`P-0014` · `accepted` · 2026-12-23 · [P-0007](0007-original-react-in-gpui.md) · [P-0008](0008-desktop-parity.md) · [P-0009](0009-desktop-runtime-ownership.md) · [P-0013](0013-full-plugin-defined-ui.md) · [S-0001 D-07.5](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [S-0004](../spec/0004-css-layout-engine.md) · [M1.3-CL](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件)

## 背景与问题

在 `P-0013` 推进全量插件定义 UI 与 `compat-gap-audit` 门禁收敛后，对 React → GPUI 渲染器的代码评审暴露出四类结构性债：

1. **CSS Module 哈希类名覆写仍有 blind spot**：`compat-gap-audit.mjs` 报告 57 处（门禁预算 60），但存在两类漏报——① `!/[A-Z0-9]/.test(prefix)` 过滤掉全小写 6 字符哈希前缀（漏报 `react-trajectory.mjs` 中 5 处 `xeixwq_*`）；② 未覆盖前缀切片写法（如 `startsWith('SNx2jG_')`、`prefix = 'V4vHZW_'`、`startsWith('BE0jCW_')`，漏报约 15 个分支）。扣除测试脚本 `react-host-parity.mjs` 的 5 处，产品代码实际约 72 处哈希覆写。
2. **显式特化与核心耦合**：仓库现有 22 处 `DSH-ADAPT[...]`（JS 15 / Rust 7）与 8 处 `DSH-CSS[...]`，另有 20+ 个业务 `data-*` 钩子渗入 `react-host.mjs` 与 `react_host.rs`。
3. **布局逻辑四处割裂**：CSS 解析/匹配/级联与树级布局推理揉在 2,538 行的 `react-css.mjs` 中；`react-host.mjs` 再次做 `ul`/`ol`/`li` 与块容器推断；16 个插件拦截器覆写 `flexGrow`/`gridColumns`/`minHeight`；`react_host.rs` `element_box()` 在 Rust 侧补隐式规则。
4. **GPUI 0.2.2 只暴露 Taffy 0.9.0 的子集**：静态审计显示 244 张上游样式表仍有 16 个布局属性直接丢弃（`box-sizing`、`grid-area`、`grid-column`、`grid-row`、`grid-template-rows`、`order`、`aspect-ratio`、`align-content` 等）及 31 个布局属性存在未解析值（如混合 `%` 与 `px` 的 `calc()`、跨轴 `grid-template-columns`），而仓库 `Cargo.lock` 已经锁定了完整支持 Block / Flexbox / CSS Grid / `calc()` 的 `taffy 0.9.0`。

## 方案对比与决策

| 路线 | 内容 | 取舍 |
| --- | --- | --- |
| **路线 1（采纳）** | 独立 Rust crate `crates/css-layout`（`dshr-css-layout`）复用已锁定 `taffy 0.9.0` 完整 `flexbox`/`grid`/`block_layout`/`calc` 能力 + GPUI 自定义 `CssLayoutElement` + JS 侧拆分 `react-css-layout.mjs` 统一布局归一化；后续阶段平滑评估 `cssparser`/`selectors` 替换手写选择器解析。 | 零新增重型构建依赖、离线 `--locked` 可复现、编译快、包体增量极小、天然兼容 GPUI `WindowTextSystem`/`ScrollHandle`/原生原子叶节点。 |
| 路线 2（暂缓） | 引入 `stylo` + `stylo_taffy`（或 `blitz-dom`）整套浏览器级 CSS 引擎。 | 对齐 Web CSS 最彻底，但依赖树重、Windows MSVC 首次编译与 `dshr.exe` 体积增量大，且需解决与 `taffy 0.9.0` 版本对齐及原生 `Input`/`ScrollHandle` 双树桥接成本。 |

**决策**：采纳**路线 1**，保持单 `dshr.exe` 运行时边界与零新增用户配置入口，通过完善的 Rust / JS / GPUI 隐藏窗口 / 审计门禁分层测试支撑长期演进。

## 实施路线

- **`M1.3-CL-01`**：补齐 `P-0014` / `S-0004` / 计划登记；修复 `compat-gap-audit.mjs` 全小写哈希前缀与前缀切片漏报并补充单元测试；新建独立 crate `crates/css-layout`（零 `gpui`/`rok-ui`/DSH 业务依赖）及 60+ 用例测试套件；JS 侧拆分 `crates/desktop/compat/react-css-layout.mjs` 并补齐单测。
- **`M1.3-CL-02`**：在 `crates/desktop/src/react_css_layout.rs` 实现自定义 GPUI `CssLayoutElement` 接入 `Surface::render_on_inner`，补齐 GPUI 隐藏窗口真实排版集成测试；清退 `react-trajectory.mjs` 首批冗余布局覆写并收紧审计门禁；重建内嵌 bundle 并完成全量验证。
- **`M1.3-CL-03`（后续）**：清理 `react-css.mjs` 旧双轨选择器索引，评估引入 `cssparser`/`selectors` 替换手写选择器解析，继续清退剩余 `DSH-ADAPT` 与哈希类名覆写。

## 约束与风险

- 严格遵守 [P-0009](0009-desktop-runtime-ownership.md) 与 [S-0001 D-07](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界)：单 `dshr.exe`，进程内 `dshr-node-ui` + `dshr-node-syntax`。
- 零新增用户配置入口（无新增配置字段、CLI 参数、环境变量或插件配置项）。
- 文本测量必须由外部 `MeasureFn`（GPUI `WindowTextSystem`）注入，禁止在布局模块内猜字宽。
- Taffy 0.9.0 `Dimension::calc` 采用 1-based 下标句柄查表（零 `unsafe` 解引用），避免违反 workspace lints。
