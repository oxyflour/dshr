# DSH 上游兼容性对照

- dsh-v0.2.2-rc.5 · 9c2670d3bce5275e0d1610272958121af87787bb · CLI SHA-512 通过
- dsh-v0.3.0-rc.1 · bb6cdc38265d7e445b9ae6e18ff025cc918a9b87 · CLI SHA-512 通过

## 静态结果

|项目|当前|候选|
|---|---|---|
| host | 4 | 5 |
| session | 4 | 4 |
| origins | subagent | subagent,side,rewind |
| node | >=24.9.0 | ^24.22.3 &#124;&#124; >=26.13.1 |
| cordis | 4.1.0 | 4.2.0 |
| reactDev | ^18.2.0 | ^19.3.1 |
| base | 99 | 104 |
| headless | 101 | 106 |
| web | 198 | 225 |

配置数量含禁用和条件行。新增升级指南 133 篇。未做语义提取的变更路径 10034 条。

## Base 变化

|插件 ID|操作|原包|候选包|
|---|---|---|---|
agent-loop | change | @deepseek-ai/dsh-agent-loop | @deepseek-ai/dsh-agent-loop
agent-preset-registry | add | — | @deepseek-ai/dsh-agent-preset-registry
cli-account | add | — | @deepseek-ai/dsh-cli-account
deepseek-account | change | @deepseek-ai/dsh-deepseek-account | @deepseek-ai/dsh-deepseek-account
deepseek-auth | add | — | @deepseek-ai/dsh-deepseek-auth
plan-mode | change | @deepseek-ai/dsh-plan-mode | @deepseek-ai/dsh-plan-mode
repeat-tool-reminder | change | @deepseek-ai/dsh-repeat-tool-reminder | @deepseek-ai/dsh-repeat-tool-reminder
session | replace | @deepseek-ai/dsh-session | @deepseek-ai/dsh-session-store
session-data-persisted | add | — | @deepseek-ai/dsh-session-data-persisted
tool-executor-native | remove | @deepseek-ai/dsh-tool-executor-native | —
tool-executor-ptc | remove | @deepseek-ai/dsh-tool-executor-ptc | —
tool-fs | change | @deepseek-ai/dsh-tool-fs | @deepseek-ai/dsh-tool-fs
tool-registry-native | add | — | @deepseek-ai/dsh-tool-registry-native
tool-registry-ptc | add | — | @deepseek-ai/dsh-tool-registry-ptc
tool-working-directory | remove | @deepseek-ai/dsh-tool-working-directory | —
upstream-skills | add | — | @deepseek-ai/dsh-upstream-skills
working-directory-context | add | — | @deepseek-ai/dsh-working-directory-context

## 会话编解码

- dsh-v0.2.2-rc.5　27 条记录往返一致
- dsh-v0.3.0-rc.1　27 条记录往返一致

使用官方 Headless 快照，补齐缺失的 seq 和 time。未验证跨版本写入与恢复。

## 影响范围

|能力|直接命中|含依赖传播|本地实现|建议测试|
|---|---:|---:|---|---|
persistence | 173 | 173 | crates/session-log | tools/m0.4/session-log-interop.mjs
session | 2191 | 2192 | crates/agent-core | tools/m0.5/agent-registry-baseline.mjs
tools | 1178 | 1178 | crates/plugin-host/src/executor.mjs | tools/m0.3/plugin-host-interop.mjs
authorization | 468 | 468 | crates/agent-core | tools/m1.4/verify-desktop-approval.py
profile | 495 | 495 | crates/plugin-host/src/profile.rs | tools/m0.5/profile-interop.mjs
model | 288 | 288 | crates/plugin-host/src/model.rs | tools/m1.4/verify-desktop-model.py
remote | 1005 | 3136 | crates/desktop/src/react_file_menu.rs | tools/m1.4/verify-desktop-menus.py
client | 8801 | 11150 | crates/desktop/src/react_client.rs | tools/m1.4/verify-embedded-sidebar.mjs
runtime | 620 | 13099 | crates/desktop | tools/m1.4/verify-desktop-process.py

按路径和名称推断，需复核。影响数包含多种观察，同一变更可能关联多个能力。

## 升级检查

阻止升级

- G1　desktop.active、desktop.candidate、npm.dependencies
- G2　dynamicRegistrations、unparsedSources
- G3　impactReview、unreviewed=9740
- G4　functionalRegression、session.fork、tool.cancel、client.lifecycle、profile.activate
- G5　officialActive-localCandidate、officialCandidate-localCandidate、localCandidate-officialCandidate、localActive-localCandidate、localCandidate-localActive、localCandidate-localCandidate、tailRecovery、singleWriter、migrationFailure
- G6　processLifetime、coreOwnership、interaction、recovery
- G7　startup、session、memory、tool、client
- G8　build、install、upgrade、rollback

详细清单见 changes.json、outside.json 和 matrix.json。
