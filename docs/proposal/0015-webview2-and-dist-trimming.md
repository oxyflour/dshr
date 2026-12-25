# 分发瘦身：Release 裁剪与系统 WebView2 替换 CEF

`P-0015` · `accepted` · 2026-12-25 · [P-0005](0005-m1-desktop-kickoff.md) · [P-0009](0009-desktop-runtime-ownership.md) · [P-0012](0012-embedded-libnode-runtime.md) · [S-0001](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) · [M1.4-DIST-01](../plan/roadmap.md#m1-gpui-desktop-与-dsh-桌面插件)

## 背景与问题

在 `P-0009` 与 `P-0012` 收敛为单进程 GPUI + 进程内 `libnode.dll` 运行时后，内置 React 界面、设置、插件管理、自动化任务、工作区文件、终端与 PDF/Office 预览均不再依赖 CEF。对 `target/dist/dshr-0.3.0-rc.5-windows-x64`（未压缩 **1083.7 MB** / `.zip` **395.2 MB**）的拆解显示：

1. **随包 CEF 154.0.33 运行时约 402 MB（37.1%）**：`libcef.dll`（276.3 MB）、`locales/`（48.5 MB）、`dxcompiler.dll` / `dxil.dll`（26.1 MB）等仅服务于右侧栏无特权的外部网页预览槽位（`sidebar-browser`），同时还带来 `kurogane` / `tanso` 绑定（约 45.28 MB rlib）、`--type=` 自重启子进程分发与 VEH 共存探针负担。
2. **Release 编译与压缩未裁剪**：根 [Cargo.toml](../../Cargo.toml) 未定义 `[profile.dist]`，`dshr.exe` 未压缩达 **64.90 MB**（其中 `.text` 占 46.43 MB）；[package-windows-preview.ps1](../../tools/m1.4/package-windows-preview.ps1) 的 MSI CAB 仍使用 `MSZIP`。

## 方案

1. **新增 `[profile.dist]` 发布配置**（继承 `release`，保持 `opt-level = 3` 与 `panic = "unwind"`）：
   - `lto = "thin"`
   - `codegen-units = 1`
   - `strip = "symbols"`
   - 保留日常 `dev` / `release` 编译速度与热路径性能。
2. **以系统 WebView2 替换 `kurogane` / CEF**：
   - 从 `crates/desktop/Cargo.toml` 移除 `kurogane`，改用已离线缓存的 `webview2-com = "=0.39.1"`（MSVC 自动静态链接 `WebView2LoaderStatic.lib`，零外部加载器 DLL）。
   - 在 [sidebar_browser.rs](../../crates/desktop/src/sidebar_browser.rs) 实现极简无特权外部网页容器：
     - 使用 `async_channel` 在 GPUI foreground executor 上等待 COM 完成回调，避免嵌套 `GetMessageA` 消息泵重入；
     - 严格限制 `http` / `https` 无凭据 URL（`NavigationStarting` 校验并 `SetCancel(true)`）；
     - 拒绝弹窗（`NewWindowRequested` → `SetHandled(true)`）与全部浏览器权限请求（`PermissionRequested` → `COREWEBVIEW2_PERMISSION_STATE_DENY`）；
     - 不注册任何宿主对象、消息通道或脚本注入；
     - 缺失 Evergreen WebView2 运行时（`0x80070002`）时返回明确中文提示且不影响主程序运行。
   - 移除 `main.rs` 中的 `--type=` 子进程分发与 `--libnode-cef-probe`，删除 `libnode_cef_probe.rs` 与 `examples/kurogane_sidebar.rs`。
3. **打包与压缩收口**：
   - [package-windows-preview.ps1](../../tools/m1.4/package-windows-preview.ps1) 与 [verify-windows-preview.ps1](../../tools/m1.4/verify-windows-preview.ps1) 移除全部 CEF 文件及 `locales/`，显式禁止打包 `libcef.dll`，并将 MSI CAB 压缩从 `MSZIP` 升级为 `LZX`（`CompressionMemory=21`）。
   - [verify-standalone-libnode.mjs](../../tools/uc/verify-standalone-libnode.mjs) 验证零 `DeepSeek Harness.exe` 且零 `libcef.dll` 独立启动及 `pnpm` 插件闭环。
   - 不新增任何用户可配置入口（命令行参数、环境变量、配置文件字段或插件配置项）。

## 备选方案与取舍

| 方案 | 优点 | 缺点与取舍 |
| --- | --- | --- |
| **保留 CEF，改为按需下载** | 离线以外仍保持 Chromium 一致性 | 需维护下载器、校验、升级与分发源，复杂度高。放弃。 |
| **彻底移除内嵌浏览器，仅跳系统默认浏览器** | 改动最小 | 失去右侧栏内嵌网页预览能力。放弃。 |
| **系统 WebView2 + `[profile.dist]` + `LZX:21`（采纳）** | 立省约 402 MB 运行时并显著缩小 `dshr.exe`，完整保留右侧栏网页预览与安全边界 | 极简精简版 Windows 若未预装 WebView2 运行时，侧栏会提示缺失但不影响主程序。 |

## 决策与后继

2026-12-25 经用户明确同意采纳。覆盖 [P-0005](0005-m1-desktop-kickoff.md) 中关于随包携带 Kurogane/CEF 的安排，保留 [P-0009](0009-desktop-runtime-ownership.md) 与 [P-0012](0012-embedded-libnode-runtime.md) 的单进程与 `libnode.dll` 边界。执行 [S-0001 `0.376-draft`](../spec/0001-runtime-and-compatibility.md#d-07-桌面运行时边界) 与 `M1.4-DIST-01`。
