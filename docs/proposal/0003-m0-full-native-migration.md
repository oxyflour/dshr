# M0 内置后端全量迁移

`P-0003` · `superseded` · 2026-11-29 · [后继提案](0004-m0-performance-first.md)

M0 迁移 DSH `0.2.2-rc.5` 随 Base 与 Headless 交付的全部后端插件。按锁定配置中的条目记录功能、条件启用规则、依赖、Rust 实现与证据。条件启用条目在其适用配置和平台验收。同一个包用于多个条目时，可共用 Rust 实现并分别验证配置和行为。[锁定配置](../progress/evidence/m0.1/headless-default.yml)

先迁并发、持久数据和核心运行时相关能力。第一条实现路径是 `session-persistence-jsonl`，从当前磁盘格式读写进入持久化服务、旧格式兼容和会话接入。Rust 原生路径和原版兼容路径用同一组数据与行为用例验收，兼容路径可作为迁移对照和回退。第三方插件继续通过 DSH 兼容入口运行。[会话日志规格](../spec/0002-session-log.md) · [迁移计划](../plan/m0-native-migration.md)
