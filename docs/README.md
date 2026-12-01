# 项目文档规范

用提案记录决策，用规格定义可验证的行为，用计划安排实现顺序，用进度记录实际证据。每份文档保留原路径，上下游通过链接关联。

## 文档入口

| 目录 | 职责 | 当前入口 |
| --- | --- | --- |
| `docs/proposal/` | 解释问题、目标、取舍和待决事项，记录采纳理由 | [框架与插件兼容路线](proposal/0001-framework-direction.md) · [Rust Cordis 内核选型](proposal/0002-rust-cordis-runtime.md) · [M0 按性能收益迁移插件](proposal/0004-m0-performance-first.md) |
| `docs/spec/` | 定义接口、状态、错误、兼容边界和验收方法 | [运行时与 DSH 兼容规格草案](spec/0001-runtime-and-compatibility.md) · [会话日志规格](spec/0002-session-log.md) |
| `docs/plan/` | 安排里程碑、任务依赖、交付物和完成条件 | [M0 至 M2 开发计划](plan/roadmap.md) |
| `docs/progress/` | 记录实际变更、测试结果、偏差和下一步 | [M0 进度](progress/m0.md) |

## 评审与变更流程

1. **Proposal** 从 `draft` 进入 `review`。评审确认目标、实施取舍和需要实测的假设后，标记 `accepted`，并链接相关 Spec。结论变化时创建后继提案并互链，旧提案标记 `superseded`。未采纳的提案标记 `rejected` 并记录原因。
2. **Spec** 从 `draft` 进入 `review`。评审者能够从每条要求写出验证步骤后，标记 `accepted`。同一文档可按独立章节分批评审。对外行为发生变化时更新规格版本和关联要求，并记录兼容或迁移规则。
3. **Plan** 在规格草拟时可同步拆任务。按 `planned → in-progress → done` 跟踪里程碑和任务，受阻时用 `blocked` 并记录恢复条件。任务开工时链接采用的规格版本。技术验证任务可以直接链接提案中的待决问题。
4. **Progress** 每次有可复验的结果、范围变更或阻塞时追加记录。关联任务，附提交、测试报告或复现命令。错误记录通过追加更正保留历史。关闭里程碑时，逐项链接验收证据，并记录已批准的范围调整。

需要修改产品方向时从 Proposal 更新，需要修改外部约定时从 Spec 更新，需要修改实施顺序时更新 Plan。Progress 记录影响和决策链接。轻量内部修正可直接挂在既有任务上。小团队可以在同一 PR 中评审有依赖的文档。

## 文件命名与最小字段

| 类型 | 路径示例 | 最小字段 |
| --- | --- | --- |
| Proposal | `proposal/0001-framework-direction.md` | `P-0001`、状态、背景、目标、方案、待决事项、决策与后继链接 |
| Spec | `spec/0001-runtime-and-compatibility.md` | `S-0001`、版本、状态、关联提案、带稳定编号的要求、验证方法 |
| Plan | `plan/roadmap.md` 或 `plan/m0.md` | 里程碑、状态、任务 ID、依赖、交付物、验收条件 |
| Progress | `progress/m0.md` | `YYYY-MM-DD`、任务 ID、状态、结果与证据、风险或阻塞、下一步 |

编号分开递增。任务 ID 采用 `M0.1` 形式，规格要求采用 `R-01`、`C-01` 等分领域编号。任务和进度条目使用相对路径链接，上游基线记录 release tag、commit 和包版本。测试证据应注明环境和实际结果，适用时附测试输入和原始报告。
