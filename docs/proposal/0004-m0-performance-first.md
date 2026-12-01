# M0 按性能收益迁移插件

`P-0004` · `accepted` · 2026-11-29 · [前案](0003-m0-full-native-migration.md)

先完成已开工的 `session-persistence-jsonl`。随后对照锁定版 DSH 测量 CLI 主流程，优先把启动、会话恢复、模型流和工具执行中收益最大的插件迁到 Rust。Rust Core 继续持有会话、工具调度和权限的权威状态。低频能力、外部 I/O 占主导的能力，以及仍依赖同步 JS 对象的插件，可由 Node 兼容执行器运行原包。

101 个 Base 和 Headless 配置条目继续用作兼容清单。按实际配置记录原生、Node 原包或待验证路径。每次默认切换复用同一组行为和数据用例，验证回退。只有在可重复的端到端工作负载里能说明影响的热点才进入下一批。与独立 Rust 微基准同时对照完整官方 CLI 和混合 CLI，单独记录 Node 启动、常驻、IPC、CPU、内存与远端服务的开销。

Windows x64 先交付可试用版本和原始性能结果。其他验收平台按路线图推进。下一批的确切名单和性能门槛待同机基线测量后冻结。[运行时规格](../spec/0001-runtime-and-compatibility.md) · [实施顺序](../plan/m0-native-migration.md)
