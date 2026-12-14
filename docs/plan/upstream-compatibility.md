# UC 上游兼容性 · in-progress

采用 [S-0003 v1.1](../spec/0003-upstream-compatibility.md)，横跨 [M0 至 M2](roadmap.md)。[证据](../progress/upstream-compatibility.md)

|任务|依赖|状态|交付与验收|
|---|---|---|---|
|UC-01|M0.1|in-progress|双版本源码与发布制品校验|
|UC-02|01 源码|done|包、Bundle、条件和覆盖差异|
|UC-03|02|in-progress|静态契约与动态注册对照|
|UC-04|03 静态|done|影响映射、传递影响和未覆盖清单|
|UC-05|04|in-progress|四组执行结果差分与证据失效|
|UC-06|05|in-progress|跨版本读写与回退验证|
|UC-07|04|done|机器矩阵及可读报告|
|UC-08|05|in-progress|Client、Slots 和生命周期验证|
|UC-09|05|in-progress|同机性能、进程所有权审计|
|UC-10|06–09|in-progress|八项门槛和拒绝路径|
|UC-11|10|in-progress|用户指定立即适配 0.3.0-rc.1。核验 Windows stable、CLI 与 Cordis，验证服务装配、工具派发、会话与桌面。保留旧版对照，按 G1 至 G8 记录切换及回退条件|

UC-12 · done · [验证记录](../progress/upstream-compatibility.md#uc-12) · 依赖 UC-08、UC-11，按 [S-0003 v1.2 UC-R7](../spec/0003-upstream-compatibility.md) 生成共享 Client 目录，验证设置页、插件页与输入栏，记录其他界面的装配边界和缺口。
