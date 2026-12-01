# 项目开发指引

## 项目目标

构建兼容 DeepSeek Harness（DSH）插件的 Rust Agent Framework。用 Rust 实现 Agent Core，CLI 和桌面共用其会话、工具调度和事件接口。桌面用 GPUI 构建，原生模块的后端用 Rust，界面用 rok-ui。原生迁移以行为回归和同等工作负载下的性能基准验收。

- **M0** 交付可从 CLI 运行的 Rust Core。完成 `session-persistence-jsonl` 后，按同机基准优先迁移对主流程性能影响最大的 DSH 后端插件，其余能力可由 Node 执行原包。锁定版 Base 和 Headless 清单继续用于兼容验证。迁移前后使用相同的行为用例，并验证切换和回退。
- **M1** 交付 GPUI Desktop，兼容目标版本随包提供的桌面插件，在工作区、会话、输入、审批、设置和插件管理等主要流程上对齐官方 Desktop。
- **M2** 稳定原生模块规范和 SDK，分批将大部分默认业务插件迁移到 Rust，有界面的模块用 rok-ui 重写。以 M1 冻结的清单和性能基准验收。

具体范围与验收条件见 [开发计划](docs/plan/roadmap.md)。

## 文档流转

按 `docs/proposal/ → docs/spec/ → docs/plan/ → docs/progress/` 推进。保留各阶段文件，通过相对链接关联提案编号、规格条目与任务 ID。

1. **Proposal** 记录目标、背景、备选方案、取舍和待决问题。按 `draft → review → accepted` 推进，采纳后链接相关 Spec。结论被替换时保留原文并链接后继提案。
2. **Spec** 定义接口、状态、错误、兼容性与迁移规则，为各项要求提供稳定编号和验证方法。评审通过后标记 `accepted`。对外行为变化时更新规格版本和受影响条目。
3. **Plan** 记录任务 ID、依赖、交付物和完成条件。可在规格草拟时拆任务，实施时链接采用的规格版本。技术验证任务可直接链接提案中的待决问题。任务采用 `planned → in-progress → done`，受阻时标记 `blocked` 并写明恢复条件。
4. **Progress** 按日期追加实际结果、范围变化和阻塞。关联任务并附提交、测试报告或复现命令。以追加方式更正旧记录。关闭里程碑时逐项链接验收证据，并记录已批准的范围调整。

产品方向变化时先更新 Proposal，对外约定变化时先更新 Spec，实施顺序变化时更新 Plan，再在 Progress 记录影响。轻量内部修正可直接关联既有任务。涉及 DSH 兼容性时，记录上游 release tag、commit 和包版本，并在兼容矩阵中添加证据。

文件命名、完整状态与最小字段见 [项目文档规范](docs/README.md)。
