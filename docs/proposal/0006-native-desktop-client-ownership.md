# 内置桌面 Client 的原生承载

`P-0006` · `superseded` · 2026-12-06 · [后继方案 P-0007](0007-original-react-in-gpui.md) · [M1 同窗承载决策](0005-m1-desktop-kickoff.md) · [D-05](../spec/0001-runtime-and-compatibility.md#d-05-内置桌面-client-的原生承载)

锁定版 DSH 的命令和输入扩展由 Client 注册。当前 GPUI 输入区还按固定菜单和会话状态直接组装这些行为。原生界面需要能响应同一 Desktop profile 的插件启停，并使用同一会话、预设及提交结果。

采纳同窗原生承载作为内置 Client 的目标。桌面以 rok-ui 渲染内置扩展，按 Desktop profile 激活已接入的 Client。使用原包的 Host 目录和服务，仍由 Rust Core 提交回合和交互结果。第三方 Web UI 沿用按需创建的共享 Kurogane。尚未完成原生适配的内置入口继续沿用 M1 的同窗兼容路径并在矩阵标注。

先接通斜杠命令目录、引用、模型与权限，以及审批、计划审阅、问题面板。以锁定版目录、可见交互和实际写入结果对照验收。直接运行 React/DOM 组件需提供浏览器或实现其依赖的渲染与交互接口，本阶段选择复用可独立运行的注册服务和已有 rok-ui 控件。通用第三方原生视图协议仍按 M2 评审。
