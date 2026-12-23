# S-0004 独立 CSS Layout 引擎规格

`v0.1` · `accepted` · 2026-12-23 · [P-0014](../proposal/0014-standalone-css-layout-engine.md) · [S-0001 D-07.5](0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [S-0003](0003-upstream-compatibility.md)

定义独立 CSS Layout 模块（`crates/css-layout` / `dshr-css-layout`）、JS 侧布局归一化层（`react-css-layout.mjs`）、GPUI `CssLayoutElement` 桥接与升级门禁的接口契约及验证要求。

## 要求

- **CL-01 模块独立性**：`crates/css-layout` 仅依赖 `taffy`（`0.9.0`）、`serde`、`serde_json`，不得依赖 `gpui`、`rok-ui`、React 或任何 DSH 业务符号。`crates/desktop/compat/react-css-layout.mjs` 仅包含通用 CSS 布局归一化与推理，不得依赖 React、DOM 或业务包名。
  - 验证：`crates/css-layout/Cargo.toml` 依赖审计 + `cargo test --offline --locked -p dshr-css-layout`；`react-css-layout.test.mjs` 独立无 DOM 运行通过。

- **CL-02 Layout IR 契约**：统一定义并序列化/反序列化（`camelCase`）：
  - `DisplayMode`: `block` / `flex` / `grid` / `none` / `contents`；
  - `BoxSizing`: `border-box` / `content-box`；
  - `PositionMode`: `relative` / `absolute`；
  - `OverflowMode`: `visible` / `clip` / `hidden` / `scroll`；
  - `FlexDirection` / `FlexWrap` / `AlignItems` / `AlignSelf` / `JustifyContent` / `JustifyItems` / `JustifySelf` / `AlignContent`；
  - `LinearCalc { percent, px }` 与 `LengthSpec`（`auto` / `px` / `percent` / `calc`）；
  - `TrackSize`（`px` / `percent` / `fr` / `auto` / `min-content` / `max-content` / `minmax` / `fit-content` / `repeat(N|auto-fill|auto-fit)`）；
  - `GridPlacementSpec`（`auto` / `line` / `span`）、`grid-template-areas`、`grid-area`、`grid-auto-flow`、`order`、`aspect-ratio`、`margin`、`padding`、`border`、`inset`、`gapRow`、`gapColumn`、可选语义 `tag`（`table`/`thead`/`tbody`/`tfoot`/`tr`/`th`/`td`/`colgroup`/`ul`/`ol`/`li`）。
  - 验证：JSON 往返序列化单测与 `react-css-layout.test.mjs` 字段契约测试。

- **CL-03 Taffy 0.9.0 完整求解与外部测量契约**：`dshr-css-layout` 启用 `taffy` 的 `flexbox`、`grid`、`block_layout`、`calc` 特性，并通过 `CalcRegistry` 1-based 下标句柄实现零 `unsafe` 的线性 `calc()` 求解。所有叶节点固有尺寸必须经外部 `MeasureFn` 注入，严禁在布局模块内硬编码字符宽度猜测。集中封装通用语义规则：`display: contents` 透明展平、垂直滚动容器常规流子项 `flex_shrink = 0` 保护、`table`/`tr`/`th`/`td`/`colgroup` 与 `ul`/`ol`/`li` 默认映射、Taffy 0.9.0 auto-sized `flex_shrink == 0` 负水平 margin 钳零规避、以及按 CSS `order` 的稳定子项重排。
  - 验证：`tests/parse_tests.rs`、`tests/block_flex_tests.rs`、`tests/grid_tests.rs`、`tests/table_and_measure_tests.rs`。

- **CL-04 GPUI `CssLayoutElement` 集成契约**：`crates/desktop/src/react_css_layout.rs` 实现自定义 GPUI `Element`。仅当节点携带 `style.css_layout` 且实际使用 GPUI `Div` 未原生支持的布局能力（如完整 Grid 轨道/区域/显式放置、Block 格式化上下文、混合线性 `calc()` 尺寸或子项显式 `gridColumn`/`gridRow`/`gridArea`/`calc`）时启用；常规 Flex 节点继续走零开销 GPUI `Div` 快速路径。外层 `element_box` 保留背景、边框、圆角、阴影、hover/focus、事件、tooltip 与 `BboxProbe`，内层 `CssLayoutElement` 负责子项布局与裁剪，且每个子 `AnyElement` 每帧严格只经历一次完整 `prepaint` 生命周期（不得重复 `layout_as_root` + `prepaint_as_root`）。
  - 验证：隐藏 GPUI 窗口集成测试验证 `grid-template-areas` + 混合轨道以及混合 `calc(100% - 40px)` + CSS `order` 最终 `Bounds` 误差 ≤ 1px。

- **CL-05 JS 侧样式与布局拆分契约**：`react-css.mjs` 保持 `createStyleEngine()` 全部既有导出兼容；将树级布局归一化（`constrainColumns`、`mixedGridTracks`、`applyChildren`）及通用默认语义迁移到 `react-css-layout.mjs`。`react-css.mjs` 的 `evaluateLayers` 补齐 `grid-template-rows`、`grid-template-areas`、`grid-auto-flow`、`grid-column`、`grid-row`、`grid-area`、`order`、`box-sizing`、`aspect-ratio`、`align-content`、`justify-items` 提取，并在无法被简单 GPUI `Style` 表达时自动透传 `style.cssLayout` 与混合 `calc()` 表达式。`normalizeStyleObject` 不再丢弃 `gridRow`、`order`、`gridColumn`、`gridArea`。
  - 验证：`react-css.test.mjs`、`react-css-layout.test.mjs`、`react-layout.test.mjs`。

- **CL-06 审计门禁无盲区契约**：`tools/m1.2/parity/compat-gap-audit.mjs` 必须导出 `scanCompatOverrides`，检出：
  1. 标准含大写/数字前缀的 CSS Module 哈希类名（`HASH_name`）；
  2. 全小写 6 字符 CSS Module 哈希类名（如 `xeixwq_overviewPreview`），同时避免误报非哈希内部标识符（如 `cordis_run`）；
  3. 哈希前缀切片字面量（如 `'SNx2jG_'`、`'V4vHZW_'`、`'BE0jCW_'`），分别统计 `hashedLiteralCount`、`hashedPrefixCount` 及总计 `hashedOverrideCount`。
  `compat-gap-audit.test.mjs` 必须包含扫描器纯单元测试与各文件/总量只降不升预算门禁。
  - 验证：`node --test tools/m1.2/parity/compat-gap-audit.test.mjs`。

- **CL-07 分层测试覆盖契约**：须同时通过 Rust `dshr-css-layout` 纯测试套件、JS 样式/布局/运行时边界/审计门禁测试、`dshr-desktop` 单测与隐藏 GPUI 窗口集成测试、`check-embedded-react.mjs` 嵌入式 libnode 交互回归，以及 `cargo build --locked -p dshr-desktop --bin dshr`。

- **CL-08 运行时与配置边界**：严格遵守 [S-0001 D-07](0001-runtime-and-compatibility.md#d-07-桌面运行时边界)，单 `dshr.exe` 启动，零新增用户可配置入口。
