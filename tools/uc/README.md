# 上游兼容性对照工具

## Windows 开发版使用 0.4.0-rc.2

在仓库根目录运行。需要 7-Zip、Node、npm、Git 和 Rust。开发版只需要锁定的 0.4.0-rc.2 分发包。111 个 Client 入口、图标、虚拟列表和语法资源均从同一个 `resources/app.asar` 按 SHA-256 校验读取。无需安装旧版 Desktop 或准备渲染缓存。0.3 安装包只解压到项目目录，系统安装和用户数据保持不变。请保留开发版 exe 同目录下的 CEF 文件和 `dsh-0.4.0-rc.2` 目录。

```powershell
npm ci --prefix tools/uc --ignore-scripts --no-audit --no-fund
node tools/uc/fetch.mjs
npm install --prefix target/uc/rc402 --no-audit --no-fund --ignore-scripts --save-exact node-win-x64@24.22.3 @deepseek-ai/dsh@0.4.0-rc.2
curl.exe -fL https://download.deepseek.com/dsh-desk/bin/win-x64/stable/deepseek-harness-0.4.0-rc.2-win-x64.exe -o target/uc/rc402-desktop.exe
node tools/uc/stage-windows.mjs
if ($LASTEXITCODE) { throw '0.3 包校验失败' }
git diff --no-index --ignore-cr-at-eol crates/desktop/compat/desktop-index-0.4.json target/uc/desktop-index.json
if ($LASTEXITCODE) { throw 'Desktop 索引不匹配' }
& target/uc/rc402/node_modules/node-win-x64/bin/node.exe tools/uc/builtin-schemas.mjs
if ($LASTEXITCODE) { throw 'Rust 内置工具与原包的接口或激活行为不一致' }
cargo build --locked -p dshr-desktop --bin dshr
```

准备完成后，运行 `cargo test --locked -p dshr-desktop --bin dshr -- --ignored installed_renderer_verifies_every_entry_from_one_archive` 可逐项核对归档。修改嵌入客户端后，运行 `node crates/desktop/compat/build-react-approval.mjs` 重新生成客户端和索引，再运行 `node tools/uc/stage-windows.mjs` 复核并重新构建。

双击 `target/debug/dshr.exe`。已有的 `DSHR_DESKTOP_DSH` 显式路径优先，其次是开发构建同目录的版本目录，目录不存在时才使用系统安装。目录残缺或版本校验失败时停止加载。测试程序位于 deps 子目录，需要显式指定分发包。以下环境变量只在当前 PowerShell 会话生效。

```powershell
$env:PATH="$(Resolve-Path 'target/uc/rc402/node_modules/node-win-x64/bin');$env:PATH"
$env:DSHR_DESKTOP_DSH=(Resolve-Path 'target/debug/dsh-0.4.0-rc.2/DeepSeek Harness.exe').Path
cargo test --locked -p dshr-desktop --bin dshr -- --ignored installed_turn_bindings_without_host installed_live_preset_catalog --test-threads=1
node tools/m0.5/profile-interop.mjs target/uc/rc402 target/debug/dshr.exe
node tools/m0.3/plugin-host-interop.mjs target/uc/rc402 target/debug/dshr.exe
```

CLI 需要原包时沿用 `--dsh-install target/uc/rc402`。用旧版做对照时，将上述显式路径指向旧版安装并使用隔离数据目录。请勿将已写入新格式的会话直接交给旧版。此流程不修改发布基线。

## 验证桌面可用性

### UC-11 草稿、文档及 PTC

沿用上面的分发包路径。测试二进制同目录须有锁定的 `dshr-rg.exe`。运行时使用临时工作区、临时凭据与本机 HTTP 模型。PTC 在 Windows 上要求私有临时目录，下面只给新建目录设置权限，退出时恢复原进程的临时目录。

```powershell
node tools/uc/builtin-schemas.mjs
$originalTemp, $originalTmp = $env:TEMP, $env:TMP
$private = New-Item -ItemType Directory -Path (Join-Path $PWD ('target/uc/ptc-' + [guid]::NewGuid().ToString('N')))
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
icacls.exe $private.FullName /inheritance:r /grant:r "*${sid}:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F"
if ($LASTEXITCODE) { throw '无法建立私有临时目录' }
try {
    $env:TEMP = $env:TMP = $private.FullName
    cargo test --locked -p dshr-desktop --bin dshr -- --ignored installed_ptc_preset_executes_the_original_program_with_rust_file_grants installed_standard_office_tools_follow_the_skill_activation_boundary installed_native_attachments_stage_cancel_and_submit_in_picker_order --test-threads=1
    if ($LASTEXITCODE) { throw 'UC-11 专项验证失败' }
} finally {
    $env:TEMP, $env:TMP = $originalTemp, $originalTmp
}
```

附件用例启动一次测试二进制，在写入暂存引用后直接退出。父进程重读并校验，检查文件和图片的选择顺序、缺失、损坏、未完成上传及会话隔离。文档用例验证技能授权前后、跨回合恢复、PDF 文件头、公式计算值和页面图片。PTC 用例执行原包 `run_code`，检查实际工具回执、授权边界和持久化的子调用。

### 原生桌面回合

使用上面的测试环境运行 `cargo test --locked -p dshr-desktop --bin dshr -- --ignored installed_native_turn_approval_and_reopen installed_account_flow_without_host installed_standard_turn_without_tools_or_host --test-threads=1`。本机 HTTP 服务使用临时凭据。双回合用例验证拒绝后无写入、重开时携带历史、仅本次允许写入及最终日志。

使用带 Pillow 的 Windows Python 运行 `python tools/uc/desktop-chat.py`。此测试按本机 1949 × 1394 窗口尺寸定位，仅对测试 PID 发送输入。分别使用标准模式与聊天模式，检查本机模型请求和进程退出，在 `target/uc/chat-*-reply.png` 和 `target/uc/chat-*-reopened.png` 人工核验界面回复及重启恢复。测试自动清除子进程的安装路径覆盖，验证双击时的资源选择。

## 对照与发布验收

[规格](../../docs/spec/0003-upstream-compatibility.md) · [任务](../../docs/plan/upstream-compatibility.md)

在仓库根目录使用 Node 24 和 Git。所有依赖仅供开发工具使用。首次准备时联网拉取锁定 tag 与 CLI tarball，后续分析可离线执行。

```powershell
npm ci --prefix tools/uc --ignore-scripts --no-audit --no-fund
node tools/uc/fetch.mjs
cargo build --locked -p dshr-session-log --bin dshr-session-log
node --test tools/uc/uc.test.mjs
node tools/uc/report.mjs
node --test tools/uc/rehearsal.test.mjs
```

报告进程退出码 0 表示可提交人工评审，2 表示报告生成成功但升级受阻，1 表示工具或输入异常，不能沿用旧报告。单独执行最后一条不会重新生成证据。缺少 Rust 可执行文件时报告会阻止数据验收。分析器使用的 Node 版本不代表候选 DSH 能在该版本启动。

## 产物与边界

在 `target/uc/` 查看 `report.md`、`matrix.json`、按 tag 命名的快照、结构化差异 `changes.json`、待复核项 `review.json`、未提取路径 `outside.json` 和场景 `scenarios.json`。官方源码只通过 Git 对象读取，不导入执行。CLI 包只验摘要。Rust 编解码检查仅操作新建的 fixture 目录，保留排错样本。

当前提取 packages 下两层、apps 下一层及 vendor/cordis 的包清单，并观察 src 下 TS/TSX 声明、接口成员、Remote 装饰器与部分注册调用。配置只组合 Base、Headless 和 Web App 的 insert 与顶层覆盖，表达式保持惰性。字段或标签解析失败时停止。Web 组合不含条件启用后的实际图。API 观察含内部类型和源码文本变化，注册点按语法匹配，不能证明运行时语义。影响推断规则见 impact.mjs。依赖闭包含可选、peer 和普通依赖。

调整下一轮对照时，独立核实 tag、提交及 npm integrity 后修改仓库内部 registry.json。上一版可留在 previous。保留旧证据，更新本轮专用的 rehearsal 测试。产品基线和适配器须另行评审。

## 证据导入

报告列出缺项，不代替真实执行器。将独立运行的报告按以下约定归档。不得把官方进程加入产品路径。测试仅使用隔离工作区与数据副本。

1. 读取 matrix.json 的 binding。该值绑定两份源码摘要、开发工具与 crates 工作树、Git HEAD、主机、Node、Rust 编解码器和场景。原始 JSON 证据必须含相同 binding。按文件字节的 SHA-256 小写十六进制值存为 `target/uc/reports/<sha256>`。
2. 在 `target/uc/<binding>.json` 放置同名 binding、G1 至 G8、reviews 和 traces。每项 `G6.coreOwnership` 等记录包含 passed 布尔值和 report 摘要。去掉 report 后必须与原始证据的同名项深度相等。G7 各项还需提供同单位的正数 budget 与按四方角色分组的 samples 数组，每组至少三次，候选本地组最大值不得超预算。各项名称见 gates.mjs。
3. reviews 将差异 subject 映射到报告摘要，对应原始证据的 reviews 同名项写入非空复核结论。一份报告可覆盖多个条目。G2 需人工覆盖 outside 清单、动态注册与解析盲区。
4. traces 按场景、角色组织。角色为 officialActive、officialCandidate、localActive、localCandidate。每项含 binary 摘要和有序 steps 数组，每步保留 action、events 数组、effects 数组和 result。动作必须与 scenarios.json 一致。只在生产证据时规范化无意义的路径和随机值，禁止丢弃顺序、重复事件或副作用。
5. 再次运行报告。工具检查内容一致性，不能证明外部执行者可信。独立评审仍须核对原始日志、参与构建和预算依据。不得用单元测试中的合成记录替代真实证据。

## 内置 Client 装配检查

[UC-12](../../docs/plan/upstream-compatibility.md) 的目录与归档索引一并生成。构建脚本从锁定的 base、web-app、desktop-host 的插入声明中提取 Client 身份，关联已校验的入口、可静态识别的 Slot、注入服务和配置命名空间。运行 `node --test tools/uc/client-registry.test.mjs` 核对身份、声明、禁用和服务变化。用 `node crates/desktop/compat/check-embedded-react.mjs` 复验嵌入交互。准备新版本时检查 [目录](../../crates/desktop/compat/client-registry-0.4.json) 差异，并单独审查动态表达式、子路径和其他 bundle 的贡献。

- 设置和插件页由 Core 按实际 Profile 选择身份。服务齐备的独立贡献使用原包。跨页面插件缺少所需服务时，只投影获准表单中可表示的字段。秘密和复杂对象不由通用控件编辑。
- 输入栏按槽位和 inputTriggers 依赖发现候选，保留会话、模型、权限等原生操作的条件。工作区的原生入口按相同的包身份处理禁用与替换。
- 目录不授予 RPC 或文件访问权。新增协议、专用编辑器、原生窗口生命周期和自定义渲染仍须适配与测试。0.2.2 对照保留独立路径。
