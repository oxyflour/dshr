# 内嵌 libnode 运行时取代 QuickJS 并支撑第三方插件

`P-0012` · `accepted` · 2026-12-19 · [P-0001](0001-framework-direction.md) · [P-0007](0007-original-react-in-gpui.md) · [P-0009](0009-desktop-runtime-ownership.md) · [P-0011](0011-layered-ui-and-quickjs-stabilization.md) · [S-0001](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [S-0003](../spec/0003-upstream-compatibility.md) · [M1.2](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件)

## 背景与问题

在 `P-0007`、`P-0009` 与 `P-0011` 落地单进程架构与三层 UI 分层后，桌面 JS 运行时仍面临三项结构性瓶颈：

1. **QuickJS 性能上限与 Polyfill 维护债**：`rquickjs`（QuickJS-ng）无 JIT，且缺失完整的 `node:crypto`、`node:vm`、`Buffer`、`URL`、`TextEncoder`/`TextDecoder`、`Intl` 与定时器实现。项目被迫维护 10 个专用 polyfill 与运行时包装文件（`react-embedded*.mjs`、`embedded-syntax.js`、`react_embedded_web.rs`、`react_embedded_cordis.rs`），高频交互与语法高亮冷加载仍明显慢于 V8。
2. **双 JS 引擎维护成本**：进程内 UI 跑 QuickJS，后端插件与工具执行器跑外部 Electron Node（`DeepSeek Harness.exe` + `ELECTRON_RUN_AS_NODE=1`），同一份 JS 生态需要在两套运行时上分别适配与排障。
3. **第三方插件与分发硬需求**：支持第三方 DSH 插件是刚需，且不能要求用户机器预装 `node`/`npm`/`pnpm`，也不能为了运行插件把官方发行包或 `app.asar` 中约 21,414 个小文件解压到 Windows NTFS，更不能在最终安装包里继续携带完整的官方 `DeepSeek Harness.exe`。

## 方案

用动态链接的内嵌 Node.js（`libnode.dll`，Node 24 LTS ABI `137`）统一承载进程内 UI 运行时与按需隔离的后台 JS 执行器，并配合单文件只读 `app.asar` 虚拟文件系统（VFS）与随包 `pnpm` 支持第三方插件：

### 1. 内部 crate `dshr-embedded-node` 与 `libnode.dll` 版本策略

- 新增工作区内部 crate [crates/embedded-node](../../crates/embedded-node/Cargo.toml)（`dshr-embedded-node`），以 C++20 桥接层（`bridge.cpp`）动态链接 `libnode.dll`（`/MD` CRT，`NODE_SHARED_MODE`、`USING_V8_SHARED`、`USING_V8_PLATFORM_SHARED`、`USING_UV_SHARED`）。
- 暴露两类原语：
  - `NodeUiRuntime`（`start` / `post_message` / `eval` / `shutdown`）：进程内常驻独立线程运行 V8 + libuv 事件循环，经内存通道收发 JSON 帧。
  - `run_node_worker(&[String]) -> i32`：调用 `node::Start` 启动标准 Node.js CLI 语义，供独立子进程复用。
- **版本锁定策略**：技术验证锁定预编译 `metacall/libnode` `v24.10.0` Windows x64（压缩包 SHA-256 `930a3b8e0ed433239e44b92ff5b8f05f64f33c932173fd53e26e38300f7a5e2a`，`libnode.dll` 92,891,648 字节，SHA-256 `07F7144821CC88D101ED7BFD8AD046DA2790F744F7C06EAE7450F02E9414FABA`，ABI `137`，V8 `13.6.233.10-node.28`，关闭指针压缩与沙箱，匹配 DSH `0.3.0-rc.1` 原生插件 ABI `137`）。正式发布构建计划由 CI 使用 `vcbuild.bat x64 release dll` 编译与上游 DSH `0.3.0-rc.1` 精确一致的 `v24.22.3` `libnode.dll`。

### 2. 进程内 `libnode` UI 运行时取代 QuickJS

- 将 [react_embedded.rs](../../crates/desktop/src/react_embedded.rs) 切换至两个独立的 `NodeUiRuntime` 线程：
  - `dshr-node-ui`：多路复用全部 7 类内置 React Client 与隔离 `node:vm` Cordis Client Compartment。
  - `dshr-node-syntax`：独立线程运行原版代码高亮与 diff 投影（[libnode-syntax.js](../../crates/desktop/compat/libnode-syntax.js)），避免语法文法编译阻塞 UI 交互。
- **安全加固**：UI 运行时在 `CommonEnvironmentSetup::Create` 时强制启用以下 `EnvironmentFlags`，且支持多实例并存而不触发 Inspector 断言：
  - `kNoCreateInspector`
  - `kNoStartDebugSignalHandler`
  - `kNoNativeAddons`
  - `kNoGlobalSearchPaths`
  - `kHideConsoleWindows`
- **构建收口与 QuickJS 清理**：将 `react-libnode.bundle.cjs` 打包并入 [build-react-approval.mjs](../../crates/desktop/compat/build-react-approval.mjs)，删除独立 `build-react-libnode.mjs`（移除非约定环境变量 `DSHR_GPUIX_INSTALL`）；从 `Cargo.toml` 与 `crates/desktop/Cargo.toml` 移除 `rquickjs` 与 `rquickjs-sys` 优化段（`Cargo.lock` 零残留）；删除 `react_embedded_web.rs`、`react_embedded_cordis.rs`、`react-embedded.mjs`、`react-embedded.bundle.js`、`react-embedded-globals.mjs`、`react-embedded-web.mjs`、`react-embedded-intl.mjs`、`react-embedded-cordis.mjs`、`react-embedded-assets.mjs`、`embedded-syntax.js` 共 10 个淘汰文件（保留仍在使用的 `react-embedded-input.mjs`）。

### 3. 复用内部 Worker + 单文件只读 `app.asar` VFS + 随包 `pnpm` + 独立分发

- 在 `dshr.exe` 主入口（[main.rs](../../crates/desktop/src/main.rs)）增加内部隐藏调度标记 `--internal-node-worker`，跳过 `AttachConsole` 并转调 `dshr_embedded_node::run_node_worker`（不出现在 `--help` 或用户文档中，非用户可配置项），同时启动时调用 `dshr_plugin_host::register_embedded_node_worker(exe)`。
- 新增产品级只读 `app.asar` VFS [asar-vfs.mjs](../../crates/plugin-host/src/asar-vfs.mjs)（`tools/uc/libnode-asar-vfs.mjs` 保留供独立验证脚本使用）：
  - 自动从 `process.argv.slice(1)` 推导 `asarPath`（零新增环境变量），设置 `globalThis.__dshrEmbeddedNodeWorker = true`，使用 `module.createRequire(process.execPath)`，通过 `app.asar.unpacked` 处理原生 `.node` 扩展。
  - 结合 Node 24 `module.registerHooks`、`Module._resolveFilename` / `_extensions` / `_load` 与只读 `node:fs` 补丁，直接从单个 `app.asar` 归档读取与解析上游 JS 包，无需解压数万个小文件。
  - 在补丁 `node:fs` 后调用 `module.syncBuiltinESMExports()`，确保 `dsh-app-boot` 等 ESM 具名导入（如 `realpathSync.native`）一致生效。
  - 针对 `dsh-app-boot` 依赖的 `node-addon-require-builtin` 在动态链接 `libnode.dll` 时无法扫描主可执行映像的问题，仅在隔离内部 worker 中传入 `--expose-internals` 并在 `module._load` 中将其桥接至 `internalRequire`。
- **后端执行器与 `pnpm` 产品路径全面切换**：
  - [executor.rs](../../crates/plugin-host/src/executor.rs) 新增 `register_embedded_node_worker`、`embedded_node_worker` 与 `desktop_root`（同时接受 `<root>/<exe>` 或 `<root>/resources/app.asar`），将 `desktop_node_command` 切换至 `dshr.exe --internal-node-worker --expose-internals` 并经分块 `DSHR_IPC_VFS_*` / `DSHR_IPC_SOURCE_*` 引导 `asar-vfs.mjs`（不再设置 `ELECTRON_RUN_AS_NODE=1` 或启动 `DeepSeek Harness.exe`）。
  - [desktop_shared.rs](../../crates/plugin-host/src/desktop_shared.rs) 增加 RAII `TempShim(PathBuf)` 生成 `node.cmd` / `node` 包装脚本，`package_runtime()`（支持 `pnpm.mjs` / `pnpm.cjs`）与 `has_primary_runtime()` 切换至 `desktop_root()`；[desktop-metadata.mjs](../../crates/plugin-host/src/desktop-metadata.mjs) 在 `__dshrEmbeddedNodeWorker` 下将 `packageManager` 指向 `process.execPath --internal-node-worker`；[desktop-turn.mjs](../../crates/plugin-host/src/desktop-turn.mjs) 与 [shell.mjs](../../crates/plugin-host/src/shell.mjs) 将 `resources/runtime/primary-runtime` 路径解析修正为相对 `process.argv[1]` 并移除 `ELECTRON_RUN_AS_NODE`。
  - [compatibility_host.rs](../../crates/desktop/src/compatibility_host.rs) 与 [react_embedded.rs](../../crates/desktop/src/react_embedded.rs) 新增 `bundled_distribution()`，直接识别 `dshr.exe` 同级 `resources/app.asar` 而无需 `DeepSeek Harness.exe`。
  - [syntax-projection.js](../../crates/plugin-host/src/syntax-projection.js) 增加运行期特征探测 `!new RegExp('(?i:^(get|post))', 'dgv').test('GET')`，在存在 V8 `13.6.233.10` 正则字节码缺陷时自动启用 `target:"ES2018"`，保障 `http` 等文法高亮在 `v24.10.0` 下与 `v24.22.3` 一致。
- **Windows 打包与 CI 构建脚本**：[package-windows-preview.ps1](../../tools/m1.4/package-windows-preview.ps1) 与 [verify-windows-preview.ps1](../../tools/m1.4/verify-windows-preview.ps1) 纳入 `libnode.dll`（PE x64 校验）与 `NODE-LICENSE.txt` 并显式禁止分发 `DeepSeek Harness.exe`；新增 [build-libnode.ps1](../../tools/uc/build-libnode.ps1) 提供 CI Windows x64 `vcbuild.bat x64 release dll` 可复现构建脚本（输出 `v24.22.3` `libnode.dll` 与 `sha256.json`）。
- 第三方插件从磁盘 `profile/node_modules` 加载，但 `@deepseek-ai/cordis`、`@deepseek-ai/dsh-tools` 等宿主包严格解析到 `app.asar` 中的同一单例（`===`）。

### 4. 与 `P-0009` / `S-0001 D-07` 的边界

- 普通启动仍然只有一个 `dshr.exe` 进程，进程内唯一 Rust Core 管理会话、回合、授权与写入。
- 内置 React UI 与语法高亮继续在 `dshr.exe` 进程内专用线程运行，禁用原生插件与全局搜索路径，无进程外 React Worker。
- 第三方/未迁移后端 JS 插件与 `pnpm` 依赖管理仅在实际请求时通过 `--internal-node-worker` 隔离到独立子进程执行，按 `D-07.3` 记录生命周期并回收；严禁用于承载内置 React UI 或完整官方 DSH Host。
- 不新增任何用户可配置入口（配置文件字段、CLI 参数、环境变量或面向用户的插件配置项）。

## 备选方案与取舍

| 方案 | 优点 | 缺点与取舍 |
| --- | --- | --- |
| **维持 QuickJS + 外置 Node 双引擎** | 无需携带 `libnode.dll` | 持续维护 10+ 个 polyfill，无 JIT 性能天花板明显，双引擎行为不一致风险高。放弃。 |
| **仅分发独立 `node.exe`（UI 仍留 QuickJS）** | 仅解决第三方插件运行时 | 无法消除 QuickJS 性能瓶颈与双引擎维护债，仍需额外分发可执行文件。放弃。 |
| **内嵌 `libnode.dll` 统一引擎（采纳）** | 彻底移除 QuickJS 与 polyfill，UI 热路径显著提速，复用同一份 ABI `137` 二进制承载第三方插件与 `pnpm`，完全摆脱对 `DeepSeek Harness.exe` 的运行时依赖 | `libnode.dll` 未压缩约 92.9 MB（MSI 压缩后约 30 MB）；普通冷启动 `WorkingSet` 约 243 MB / `Private` 约 323 MB。相较双引擎与携带完整 Electron（含重复 Chromium），总包体与架构复杂度均更优。 |

## 验收闸门与实测结果

详见 [M1.2-NODE-01 验证记录](../progress/m1.md#m12-node-01--2026-12-19)：

- **Gate #1 · `libnode.dll` + `libcef.dll` 双序共存**：经 [verify-libnode-cef.mjs](../../tools/uc/verify-libnode-cef.mjs) 在独立进程中分别验证 `node-first`（`checks=50`）与 `cef-first`（`checks=51`）两种 VEH 注册顺序，并发执行 3 轮 CEF 154.0.33 子浏览器开关周期与 Wasm 越界陷阱/JS 异常/`node:crypto`/`node:vm`/定时器，双序均零崩溃退出 `0`，零残留子进程。
- **Gate #2 · 进程内 `libnode` 替代 QuickJS 与同机 A/B 基准**：Debug 同机对照中，`embedded_ui_input_opens_permission_menu_before_host` 从 362.8 ms 降至 **136.6 ms（2.66×）**，`code_highlights`（3 项）从 12.11 s 降至 **4.75 s（2.55×）**，`embedded_ui_all_clients_survive_guest_timeout_and_window_close` 从 3.83 s 降至 **1.09 s（3.51×）**。工作区单测、`runtime-boundary.test.mjs`、`--ignored` 桌面集成测试与 6 套嵌入交互回归均无 `libnode` 回归。
- **Gate #3 · 隔离 worker + 单文件 `app.asar` VFS + 随包 `pnpm` 端到端**：经 [libnode-pnpm-plugin-e2e.mjs](../../tools/uc/libnode-pnpm-plugin-e2e.mjs) 在清空外部 `node`/`npm`/`pnpm`/`DeepSeek Harness.exe` 的 `PATH` 下，用本地回环 npm registry + 上游 `runProfilePnpm` + 随包 `pnpm 11.28.5` 完成真实第三方插件（含传递依赖）的安装、从单文件 `app.asar` 启动、宿主单例身份校验（`singletonMatched=true`）、执行 `defineTool` 工具（`toolResult="helper:pong"`）及干净卸载（`removed=true`）。
- **Gate #4 · 后端执行器、独立分发与 Windows 打包收口**：
  - `installed_shared_desktop_services` 在仅含 `resources/app.asar`（无 `DeepSeek Harness.exe`）的临时目录下通过（**7.37s**，子进程 `PID 9172` 干净回收）。
  - [verify-standalone-libnode.mjs](../../tools/uc/verify-standalone-libnode.mjs) 在独立分发目录（无 `DeepSeek Harness.exe`、未设 `DSHR_DESKTOP_DSH`、空 `LOCALAPPDATA`、清洗 `PATH`）通过单进程冷启动（`STANDALONE_COLD_LAUNCH_OK childCount=0`）与产品 `asar-vfs.mjs` + 随包 `pnpm` 第三方插件端到端闭环（`STANDALONE_PNPM_OK`，`singletonMatched=true`，`toolResult="standalone:ok"`，`removed=true`）。
  - [package-windows-preview.ps1](../../tools/m1.4/package-windows-preview.ps1)、[verify-windows-preview.ps1](../../tools/m1.4/verify-windows-preview.ps1) 与 [build-libnode.ps1](../../tools/uc/build-libnode.ps1) 全部通过 PowerShell 语法解析检查，纳入 `libnode.dll`（PE x64 校验）+ `NODE-LICENSE.txt` 并显式禁止分发 `DeepSeek Harness.exe`。
  - 修复 `v24.10.0`（V8 `13.6.233.10`）下 `(?i:^(get|post))` + `dgv` 字节码缺陷后，`code_highlights` 3/3 全部通过（无须修改 `code_highlights.rs`），`installed_turn_bindings_without_host` 通过。

## 发布工程说明

`P-0012` 全部代码、验证与打包脚本改造均已完成。后续仅需在发布流水线的 Windows x64 CI Runner（配备 VS 2022 + Python 3）上执行 [build-libnode.ps1](../../tools/uc/build-libnode.ps1)，产出与目标 DSH 发行版精确一致的 `v24.22.3` 正式签名 `libnode.dll` 及 `sha256.json` 清单即可。
