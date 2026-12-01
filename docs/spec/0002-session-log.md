# 会话日志物理格式与持久化

`S-0002` · `0.56-draft` · `draft` · [M0 性能优先提案](../proposal/0004-m0-performance-first.md)

DSH `0.2.2-rc.5` 的 `session-persistence-jsonl` 使用 v4 会话文件。未压缩形式为 `session.v4.jsonl`，压缩形式为 `session.v4.jsonl.zstd`。Rust 编解码器以 JSON 物理记录为输入和输出，保留记录顺序、扩展字段、会话 ID 和 fork 继承标记。[锁定后端](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/packages/session/session-persistence-jsonl/README.md)

## v4 磁盘格式与 Windows 写入

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-01` | v4 日志的首条完整记录是会话头，后续完整事件记录的 `seq` 从零连续递增。非 v4 日志返回版本错误。 | 官方后端写入带 Unicode 的 fork 会话，Rust 读取头部和事件，官方后端重新打开 Rust 转出的文件后读回相同事件与继承区间。 |
| `SL-02` | Zstandard 形式的首帧单独存放会话头。后续帧存放事件。Rust 写入带校验和的独立帧。 | 官方生成的多帧压缩日志可由 Rust 解码，Rust 生成的压缩日志可由官方后端打开。 |
| `SL-03` | 遇到不完整的末尾记录或压缩帧，返回其中已完整解出的事件并标记尾部状态。完整帧校验错误、完整事件行的 JSON 或封套错误须拒绝。 | 截去最后帧的部分校验字节及追加一条缺换行的 JSON 记录。再破坏完整帧校验值，或追加一条完整但序号跳跃的事件。验证恢复与拒绝分支。 |
| `SL-04` | Windows 写入句柄使用与原包相同的命名信号量，持锁至文件句柄关闭。持锁期间另一写者立即失败，读者可访问已落盘的记录。 | 由原包和 Rust 分别持锁，验证另一侧争用失败、原包可并发读取、Rust 关闭后原包可重获锁。 |
| `SL-05` | 对已完整落盘的 v4 文件，写入句柄验证整批事件的封套和连续序号，再追加并同步到磁盘。写入或同步失败时在原写入权内截回旧长度，恢复写入位置并同步。恢复成功时允许重试，恢复失败时当前句柄报告两项错误并拒绝继续追加。 | 以 JSONL 和 Zstandard 各跑一轮原包写入、Rust 追加、原包再追加。验证无效批次与尾部截断保持原字节。注入部分写入与整批写入后失败，复核原长度和重试结果。以只读句柄覆盖写入和回退均失败。 |
| `SL-06` | Windows 首次发布按原版规则编码项目目录及会话 ID。同一写入锁覆盖发布和后续追加。首批随会话头写入临时文件并同步，再用带 `MOVEFILE_WRITE_THROUGH` 的同卷移动发布。已有 generation 时失败。 | 用带中文路径和非 ASCII ID 的会话验证原版定位、读取首批及追加事件。验证空会话、同会话并发创建、不同编码与旧文件存在时拒绝发布、无效首批不生成文件。 |
| `SL-42` | 按 R-13 合并工具步骤过渡。Rust Zstandard 后端将一次过渡作为一个带校验和的事件帧写入，JSONL 逐行记录同一批事件。锁定 Node 持久化后端接收同一批逻辑事件。尾部按 SL-15、SL-16 恢复。 | 核对相邻事件所在的物理帧，截去过渡帧开头或末尾，再验证恢复和原包读回。[物理验证](../progress/evidence/m0.5/step-batching-interop.json) |
| `SL-45` | 按 R-16 将有首个工具派发的模型响应写为一个批次。Zstandard 使用一帧，JSONL 保留两行原有事件及顺序。只有助手消息的有效前缀恢复为未启动调用，有派发记录的前缀恢复为结果未知，并引用该派发序号。 | 截断两种编码的派发批次。恢复后核对错误类别、引用、完整日志、执行次数及原包读回。[物理帧与 JSONL 对照](../progress/evidence/m0.5/first-dispatch-interop.json) |
| `SL-46` | R-17 在发送摘要前提交 `compaction/start`。成功后按原版 v4 顺序写入 `compaction/summary`、引用准确可见区间的替换用户消息及 `compaction/end`。失败或取消用带错误的 `compaction/end` 闭合。重开遇到未闭合的压缩记录时，先写中断结束记录，再结算原回合并接纳新输入。 | 在已保存的原版长历史上压缩并由官方续写，核对保留的旧日志和替换引用。注入摘要失败、取消及关闭前中断，验证无未闭合事务。 |
| `SL-47` | R-19 为手动压缩写入 `command/run`。对应的压缩事务使用 `turn: null`，各压缩事件和检查点来源记录相同的 `sourceCommandId`。成功时 `command/done` 引用摘要序号。空操作只保留命令记录。摘要失败或取消结算压缩事务及命令结果，保留原历史。 | 用 Rust 写入原版会话副本，再让官方 Headless 续写，核对命令 ID、来源序号、历史前缀和检查点投影。对照空操作、失败和取消的收尾记录。[实测](../progress/evidence/m0.5/compaction-controls-interop.json) |
| `SL-48` | R-20 对每个裁剪项追加相邻的 `compaction/prune` 和 `tool/result` 替换记录。两条都引用同一个当前可见结果。前者保留旧节点的固定启发式估算，后者只改变结果内容。旧日志仍可完整读取。续跑使用已提交的替换记录。 | 将原包和 Rust 产出的裁剪记录互相读回，逐项核对原始日志、节点引用、启发式价格、角色和调度标识。检查重启续跑不会重复裁剪预算以内的节点。[互操作证据](../progress/evidence/m0.5/tool-result-pruner-interop.json) |

调试工具 `dshr-session-log inspect` 读取物理记录，`transcode` 向标准输出写出有效前缀。Windows 的 `V4SessionWriter` 提供底层严格打开和普通会话的恢复打开两条入口，前者校验封套、序号及压缩帧。普通入口的尾部规则见 SL-15 至 SL-17，事件与会话关系见 SL-22 至 SL-23。[Rust 编解码器](../../crates/session-log/src/lib.rs) · [Windows 写入句柄](../../crates/session-log/src/writer.rs) · [Win32 发布接口](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw) · [互操作用例](../../tools/m0.4/session-log-interop.mjs) · [实测结果](../progress/evidence/m0.4/session-log-interop.json)

Windows 写入句柄按需分配 Zstandard 编码上下文。每次追加重置上下文的会话状态并生成带校验和的独立帧。编码失败时丢弃本批内存输出，重试从新帧开始。每个批次按 SL-05 确认磁盘同步后才返回。[编码与重试验证](../../crates/session-log/src/frames.rs) · [冷启动 A/B](../progress/evidence/m0.5/cli-reused-zstd-cold-ab.json) · [千轮续跑 A/B](../progress/evidence/m0.5/cli-reused-zstd-resume-ab.json)

Windows 的普通 v4 追加使用 `File::sync_all`。`tool/result` 提交后才发布通知，通知可取消后续工具派发和步骤。现有提交及恢复边界适用于 JSONL 和 Zstandard。同步候选的试验和取舍记录在进度文档。[工具回合落盘评估](../progress/m0.md#m04-工具回合落盘候选收尾)

## v3 → v4 会话升级

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-07` | Windows 的 `upgrade-v3` 从 DSH 目录中的完整 v3 文件发布同编码的 v4 文件。持有 DSH 写入锁，写临时文件并同步后发布。保留 v3 字节。已有 v4 或更新代、另一种编码的 v3、无法识别的必需事件和不完整尾部须拒绝。 | JSONL 和 Zstandard 各用同一原版样本的两份副本，对照 v3 字节、发布结果和拒绝分支。 |
| `SL-08` | 升级保留会话头与最终继承边界。将旧工具输出格式升级为独立的 `tool` 消息，迁移已知来源和内容标记，保留可忽略的扩展事件。遇到插入了下一轮输入但尚未写入上一轮结束事件的历史记录，补一条 `interrupted` 回合结尾，重算已知事件引用。 | 两种编码均与原版持久化模块升级结果逐事件对照。用工具结果扩展字段、压缩序号范围、标题引用及未知可忽略事件验证引用与扩展数据。 |
| `SL-09` | 使用完整数据根目录收集同编码的直接子会话。补全当前会话自己的子会话目录，依据子会话首个且唯一的已知描述符分类。无支持的描述符时写入 `unknown`。 | 对照两个直接子会话的目录、带继承的子会话切点、发布后的 Rust CLI 续跑与原版读回。 |

升级命令接收源日志的完整路径，配套 `dshr history` 和 `dshr run` 可读取两种 v4 编码。遇到子会话路径身份冲突、可识别但不完整或不支持的子会话日志、子会话来源变更时，迁移返回错误。试用需复制完整数据根目录，以便发现同属一个根目录的子会话。[Rust 迁移实现](../../crates/session-log/src/migration.rs) · [对照验证](../../tools/m0.4/session-v3-interop.mjs) · [结果与样本](../progress/evidence/m0.4/session-v3-interop.json)

## v2 → v3 → v4 会话升级

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-10` | Windows 的 `upgrade-v2` 在同一写入锁下转换 v2 事件并发布同编码的 v4。首个步骤建立空的系统消息，之后每次请求头中的系统提示发生变化时，在其所属步骤内替换该消息。生成 ID、事件坐标和字段保留按锁定版规则处理。旧 `code` preset 和工具派发事件名迁到 PTC，派发参数原样保留。对 v2 首个步骤前的消息、没有所属步骤的提示变化、未知事件、ID 冲突和缺少开始事件的 PTC 派发返回错误。 | 用锁定版编码器生成多个系统提示、提示清除、标题引用、工具结果及子会话样本。在两种编码下与原版逐条比较，再用 Rust 续跑、原版读回。 |

已有 v3 或更新的文件时，`upgrade-v2` 拒绝用旧代发布 v4。升级按最终继承切点换算事件坐标，只把最终 v4 文件发布到磁盘。[上游 v2 转换规范](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/session/session-format-v2-to-v3/README.zh.md) · [锁定版对照结果](../progress/evidence/m0.4/session-v2-interop.json)

## v1 → v4 会话升级

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-11` | Windows 的 `upgrade-v1` 把已结算的 Assistant 流嵌入消息，把未被消息认领的流归档成 `assistant/attempt`。保留分片、时间差、工具身份和原有非流事件的相对顺序。按原版规则识别 `seedLength`，将继承边界转为当前标记。拒绝跨继承边界的流、局部认领和指向已消耗分片的引用。只发布最终 v4。 | JSONL 与 Zstandard 各跑一次锁定版的升级对照，覆盖逐条与打包流、失败尝试、重试、继承标记和升级后续跑。 |
| `SL-12` | 旧代迁移发布 v4 前重放嵌入式 Assistant 流。非空流的消息内容、用量和重放状态须与记录一致。取消和输出上限场景按锁定版规则选择可保留的块。 | 对照原版重放含文本、工具、用量和重放状态的样本。分别改动内容、用量及重放状态，两端均须拒绝发布。 |

Rust 直接消费 v0 和 v1 的打包分片数组，在合并后保留原分片和时间差，以逻辑序号计算消息认领范围。长会话的内存和耗时待测。[上游 Assistant 流迁移](https://github.com/deepseek-ai/deepseek-harness/blob/master/.agents/notes/implemented/architecture/2026-09-01-v2-embedded-assistant-streams.md) · [锁定版验证](../progress/evidence/m0.4/session-v1-interop.json)

## v0 → v4 会话升级

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-13` | Windows 的 `upgrade-v0` 读取 `session.jsonl` 或其 Zstandard 版本，按锁定版规则转换旧消息、回合结束、请求头、重试和压缩事件，再执行各相邻版本的转换。工具结果替换只允许修改内容，沿用消息 ID、工具 ID 和原坐标。保留历史交付水位。对无转换规则的事件或无效负载返回错误。 | 对照真实原包的迁移和发布，从旧消息和请求样本验证 ID、工具替换、压缩、交付水位、继承和续跑。用两种编码验证原版同样拒绝的样本。 |

在 Windows 的完整数据根目录副本中可显式运行 `dshr-session-log upgrade-v0 <文件>`。v0 至 v3 的预览均只发布同编码的最终 v4。[上游版本迁移规则](https://github.com/deepseek-ai/deepseek-harness/blob/master/.agents/notes/implemented/architecture/2026-08-31-released-session-format-migrations.zh.md) · [锁定版验证](../progress/evidence/m0.4/session-v0-interop.json)

## 正常读取和写入

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-14` | 普通读取和写入按会话 ID 在根目录定位唯一会话，再选择最高代。最高代格式未来或损坏时返回错误。读取旧代时在内存升级，写入旧代时在单一写入权下发布并续写 v4，新会话仍由 `run` 创建。CLI 会核对源头的会话 ID 和显式提供的工作区。 | v0 至 v3 两种编码均用 `history` 查看后用 `run` 续跑。比较原版在升级前后的读取结果，并对照持锁、未知最高代、损坏最高代、混用编码和身份不符。 |

Windows CLI 的 `history` 以及 `title` 查询走只读路径。`run` 和 `title --rename` 用写入路径。历史快照返回和发布前复核源文件、相关子会话集合及其内容。子会话只需提供稳定的快照。发布后原会话的同一个写入锁由续写句柄接管。[原版读写规则](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/session/session-persistence-jsonl/README.md) · [对照验证](../progress/evidence/m0.4/session-auto-upgrade.json)

## 导出独立会话给官方 Headless

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-38` | `dshr export-headless --data-dir SOURCE --session ID --output-data-dir NEW_DIR` 从完整的独立 v4 会话发布同编码副本。保留会话标识、初始工作区和其余头字段。旧会话缺系统消息头时，在第一个可见消息所在步骤的开始事件之后插入空的系统消息，并更新后续事件序号和已知引用。已有系统消息头或暂无可见消息时，完整保留逻辑事件。源目录保持只读。目标必须是源根之外的新目录，父目录须存在。拒绝旧代、损坏尾部、继承、子会话或带 agent preset 的会话。需要移动序号时，拒绝坐标规则未知的事件。 | JSONL 和 Zstandard 各用旧版 DSHR 生成没有系统消息头的会话，核对源文件哈希、标题和待办引用，使用官方 Headless 续跑，再切回 Rust。验证已有头的导出、内嵌与已有目标的拒绝，以及损坏尾部和未知事件的拒绝。[双向续跑证据](../progress/evidence/m0.5/headless-resume-interop.json) |
| `SL-39` | Rust CLI 新建会话时，在第一个可见消息前预留受保护的 `system/message`。未启用 profile 系统提示时写入空内容，已启用时按 [R-08](0001-runtime-and-compatibility.md#m04-系统提示和目录上下文) 渲染。历史中已有可见消息时按已提交的替换顺序续跑。 | 新建会话由官方 Headless 直接接管，并由 Rust 重开读回。确认空系统消息不向模型添加文本，保留已提交的系统头和替换历史。[双向续跑证据](../progress/evidence/m0.5/headless-resume-interop.json) · [压缩和系统历史互操作](../progress/evidence/m0.5/session-surface-interop.json) |
| `SL-43` | 由显式 profile 生成的 Rust `system/message.data` 记录可选 `dshrPromptVersion: 1`。系统更新用标准追加或单节点替换，替换引用目标 `seq`。标记随 Rust 或锁定原包日志读回，未标记的节点不由 Rust 动态更新。 | 验证官方读回与接管、Rust 重开、删除尾部提示、合法替换引用和业务记录保持。[动态提示对照](../progress/evidence/m0.5/dynamic-prompt-interop.json) |
| `SL-44` | 工具历史使用 v4 `request/header`、`startsSeries` 与 `developer/message`。新增声明通过 `headerSeq` 引用工具定义。Flash 可由同一序列的记录恢复延迟工具声明，协议投影不改写日志。 | 用相同历史对照原包投影及 Rust HTTP 请求，核对声明、消息顺序和缺少更新时的降级。[工具历史对照](../progress/evidence/m0.5/tool-history-interop.json) |
| `SL-40` | 图片在 `user/message.data.content` 或 `tool/result.data.message.content` 中存为 `image`，`attachment` 包含原版的媒体类型、大小、尺寸、显示名及规范化内容的 `sha256:` 标识。工具结果保留文本及图片块的顺序、原调用 ID 和派发序号。Rust 和锁定原包共用 DSH Home 的 `attachments/v1/objects/<摘要前两位>/<摘要>`。Rust 直接投影以只读方式打开同一对象并校验完整性，原包缓存变体走兼容路径。接管导出的日志时使用同一 DSH Home 或等价的附件对象副本。 | 检查 v4 事件、对象哈希、同内容异名、重启、双向读回和工具结果回填。验证缺失、损坏及越界对象不会被发送。[附件互操作](../progress/evidence/m0.5/cli-native-image-projection-ab.json) · [图片工具](../progress/evidence/m0.5/tool-fs-read-image-package-proof.json) |
| `SL-50` | Windows 原生图像入库先按 R-23 校验整批输入，随后通过绑定到 DSH Home 的目录句柄写同目录暂存对象。同步对象内容后以排他命名发布，设置只读属性，再向会话提供引用。已有同名对象只有在逐字节校验通过后才可复用。对象路径下的重解析点及错误内容会导致入库失败。 | 检查含无效输入时的整批拒绝、并发发布、损坏的同摘要对象、越界目录、原包读取及会话双向续写。[入库验证](../progress/evidence/m0.5/cli-native-image-ingest-ab.json) |
| `SL-41` | DeepSeek Messages 在首个实际请求前记录请求的提供商、模型和工具定义，重试复用该请求边界。在相应 `assistant/attempt` 后提交 `llm/retry`。重试序号从 1 开始，同一个回合、步骤、提供商和策略键使用同一重试 ID。等待完成后提交 `llm/retry-started` 再调用提供商。取消等待时，已提交的计划保留且没有对应的启动事件。 | 检查请求边界、重试顺序和引用，用原版恢复包含重试的 v4 导出，再切回 Rust。[双向续跑证据](../progress/evidence/m0.5/request-boundary-retry-proof.json) |

## 尾部恢复

`SL-51` 的授权记录使用标准 v4 非表面事件。每项状态由最后一条 `permission/preset`、`sandbox/mode` 或 `approval/policy` 确定。显式扩大文件权限时，先持久化 `approval/asked`，再询问应答端。用同一 ID 配对 `approval/decided`，记录落在派发与 `tool/result` 之间。`allowed-once` 在调用文件后端之前持久化，后续调用按会话原有模式重新授权。重开未结束的回合时，Core 在补齐工具结果和回合终止前为未结算的审批追加 `cancelled`，保留已经结算的事件。[R-25](0001-runtime-and-compatibility.md#m03-headless-一次性执行) · [一次性批准](../progress/evidence/m0.5/approval-stdio-interop.json) · [中断恢复](../progress/evidence/m0.5/session-permission-package-proof.json)

新会话采用 DSH profile 的默认 preset 时，依次写入名称、sandbox 和审批策略。显式切换先写变化的名称，再写变化的 sandbox 或策略。两个名称对应相同权限时只记录名称，重复选择当前生效的名称时不增加事件。显式 `--approval-policy` 在 preset 之后生效，变化时另记一条 `approval/policy`。[自定义 preset](../progress/evidence/m0.5/custom-permission-package-proof.json)

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-15` | Windows 读取 v4 时恢复已完整解码的记录。无换行的最终 JSONL 片段可丢弃。从截断的 Zstandard 帧中恢复完整行。完整帧校验错误以及坏记录之后还存在回合结尾须拒绝。 | 使用两端读取同一份截断样本。对照物理截断、最后一回合里的坏行、已提交区域的损坏及只读访问。 |
| `SL-16` | 普通写入路径在首次有效追加时原子发布修复后的当前代，保留完整前缀的字节和截断帧中可恢复的事件。先同步同目录暂存文件，再在写入锁下替换。逻辑回合中断修复继续由 Core 追加。 | 复跑同一会话并用原包读回，区分已派发但无结果、从未派发和已落盘的工具记录。模拟替换失败并比较原始字节。 |
| `SL-17` | 普通入口允许 v0 至 v3 源日志保留截断的物理尾部。用完整行恢复，写端仅发布最终 v4 并保留源文件。显式 `upgrade-vN` 诊断入口继续要求完整的旧文件。 | 为每个版本、每种编码截断最终记录或压缩校验和，与原版对照读取及续跑。 |

对 v4 的 JSONL，坏记录与之后的记录可作为未提交尾部舍弃，条件是后面没有 `turn/end`。原版禁止的结构字段仍拒绝。完整 Zstandard 帧里有坏行或未闭合记录时拒绝恢复。修复时 Rust 把完整物理前缀、恢复出来的行和本次追加写入同一暂存文件，再执行一次写穿透替换。普通读和无事件追加保留原始文件。当前实现需要在替换时复制完整物理前缀，长会话的内存与峰值空间待测。[原版尾部规则](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/subsystems/persistence.zh.md) · [可恢复尾部验证](../progress/evidence/m0.4/session-tail-recovery.json) · [旧版本对照](../progress/evidence/m0.4/session-auto-torn.json)

## 会话目录查询

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-18` | `stat` 和 `list` 查询已发布会话的当前逻辑头、格式状态、物理路径、字节数和 revision。只读取 JSONL 首行或首个完整 Zstandard 帧。旧代 revision 需随根目录内任一已选代变化而变化，包括头损坏的文件。缺失会话的 CLI `stat` 输出 `null`。 | JSONL 与 Zstandard 对照 v0–v4 完整返回值，包含同路径的 revision。验证修改坏头文件时旧代的 revision 改变。损坏事件正文和大正文仍可列出，未来代查询报错且列表跳过。 |
| `SL-19` | 根目录内只允许一种编码，并拒绝平铺旧布局。忽略非规范代文件名及临时文件，拒绝跨工作区的重复 ID。缺省 `--workspace` 时打开已保存的会话 ID，新会话使用当前目录。非空根目录沿用现有编码。 | 由原版和 Rust 交叉创建、定位、续跑和查询。用两个工作区、无工作区记录、重复 ID、混用编码、平铺旧布局以及大写和前导零文件名对照。 |

每次 CLI 查询扫描数据根目录。原包通过配置选择编码，Rust CLI 从现有根目录推断，新根默认 Zstandard。Windows 原生首次发布额外串行化同根的 Rust 进程，原包与 Rust 通过既有的同目录写入锁交替使用数据。跨实现并发从不同工作区创建同一新 ID 仍待验证。[原包互操作脚本](../../tools/m0.4/session-catalog-interop.mjs) · [对照与冷启动数据](../progress/evidence/m0.4/session-catalog-interop.json)

Windows 对较大的会话根并行枚举各会话的日志代，列出会话时再并行读取选中日志的会话头。每段最多四路，按实际枚举顺序处理返回值和错误。每次扫描仍核对根目录编码及日志代，遇到重复 ID 保持拒绝。[Windows 分段基准](../progress/evidence/m0.5/session-catalog-phases.json)

## 原包会话查询

| 编号 | 要求 | 验证方法 |
| --- | --- | --- |
| `SL-34` | `dshr query` 从标准输入或 `--request FILE` 读取 UTF-8 JSON Lines。每条请求的 `op` 使用原包方法名，`args` 为位置参数数组。每行输出 `{"ok":true,"result":...}` 或带 `error.name`、`error.code`（有值时）和 `error.message` 的失败结果。用同一进程处理后续请求，结束输入后卸载 Node 原包。 | 在同一数据根上对照 Rust 持久化、`--persistence dsh` 及原包直挂。验证文件 BOM、无效请求后续处理、两种日志编码和超过单帧的 Unicode 记录。 |
| `SL-35` | 原包查询使用 Rust 持久化时，Node 通过会话目录、元数据和只读快照获得数据。Node 保留事件窗口、标题、已折叠消息、关系、过滤和 SQLite 全文语义。`session-query-sqlite` 的字面配置来自同一 DSH profile。Base、Headless 和未指定 DSH profile 时默认 `openAt: never`。`first-search` 在首次搜索打开索引，`startup` 在激活时打开。索引路径来自配置。 | 检查默认关闭、按需和启动时打开、禁用插件、跨工作区及单会话检索、中文过滤、源日志字节不变，并核对外部提交对索引的更新。 |
| `SL-36` | 分页沿用原包返回的 `nextCursor`。在同一 `dshr query` 常驻实例上，以相同查询、过滤条件和页大小带回该值。原包拒绝其他进程的游标以及已失效的索引代。 | 对照两类搜索的后续页面，以及在重启和外部追加后拒绝旧游标。 |
| `SL-41` | Windows CLI 的标准 `openAt: never` 配置下，Rust 支持列出、过滤、批量读取标题和读取完整当前代会话的消息表面。保持原包记录、标题来源和排序语义。全文请求返回原版索引禁用错误。使用 `--query-backend dsh` 可显式切回原包。自动模式在自定义配置、原包存储、需按本地语言比较同时间戳 ID、需合成恢复事件或调用其他查询时使用原包。 | 用相同数据比较 Rust、锁定原包及混合查询，覆盖两种日志编码、空目录、缺失会话、过滤与批处理、表面替换、已提交更新、回退和空 `PATH`。 |

标准 Rust 查询可省略 DSH 安装。需要原包的单条请求在装有锁定版时按需启动执行器，并复用其查询实例。强制 Rust 或未提供安装时，需原包的请求返回 `SESSION_QUERY_ORIGINAL_REQUIRED`。启用 `startup` 的索引在开始读取请求前打开。[原生查询与原包对照](../progress/evidence/m0.5/cli-native-query-ab.json)

已开放 `listSessions`、`filterSessions`、`readSession`、`readTitle`、`readTitleSnapshot`、`readTitleSnapshots`、`listEvents`、`filterEvents`、`readSurface`、`traceSession`、`traceEvent`、`readEvent`、`searchSessions` 和 `searchEvents`。例如 `{"op":"readEvent","args":[{"sessionId":"demo","seq":2,"before":1,"after":2}]}`。Windows CLI 读取持久化会话。活会话观察租约和函数式检查属于 Node 内部服务接口。[行为与计时](../progress/evidence/m0.5/session-query-interop.json)

## 内置会话投影

| 编号 | 要求 | 验证方法 |
| --- | --- | --- |
| `SL-32` | `dshr projections --session ID` 从恢复的已提交前缀读取 `title`、`workingDirectory` 和 `todos`。`asOfSeq` 为该前缀最后一个事件序号，空历史为 `-1`。标题和目录采用最后一次变更，目录从会话头的 `cwd` 初始化。`todo/write` 替换清单，`turn/start` 清空。CLI 可指定初始工作区校验身份，沿用现有数据根与 profile，查询不写入会话历史。 | 同一流程比较 Rust 与 `--persistence dsh` 的快照。覆盖 Unicode 目录和标题、JSONL、Zstandard、空历史、恢复续跑和待办清空。 |
| `SL-33` | Rust Core 打开会话时恢复这三个投影。后续只应用成功提交的新事件，读取当前工作目录直接使用其投影。Node 原包查询使用同一个持久化工作进程的原版投影注册表；读已提交历史时按原包定义折叠。 | 对照整份历史折叠及跨多个更新批次的快照。验证目录回退及原包待办继续走既有的事件提交路径。 |
| `SL-55` | Rust CLI 以已提交日志为依据重算内置投影。原版 Node 持久缓存按会话身份及事件水位复用检查点。用完整日志恢复时，先应用适用检查点，再重放后续事件；身份不符、水位超前或记录无效时重新折叠。原版列表读取缓存时可返回旧水位。 | 用两个独立 Node 进程重新加载原包写入的缓存。通过 DSHR 的 Rust 持久化路径追加标题，再对照完整恢复和 Rust 投影。覆盖错误会话身份、超前水位和无效记录，核对回退保留原始会话文件。[跨进程对照](../progress/evidence/m0.5/session-projection-cache-cross-process.json) |

这三个投影覆盖 CLI 和 Core 当前已用到的会话事实。原包持久缓存由原版 Node 服务使用，客户端投影订阅及其他插件的注册契约继续独立验收。[行为和性能对照](../progress/evidence/m0.5/session-projection-interop.json)

## 延迟发布与服务生命周期

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-20` | 创建时只在同一服务实例登记写入权和会话头。该实例的 `read/stat/list` 可见空会话及内存 revision，磁盘查询和其他进程暂不可见。空追加和无效批次保持未发布。首次有效追加或句柄级、服务级显式 flush 原子发布。服务级 flush 尝试所有打开的写句柄，再报告失败项。 | 用锁定原包同时创建同 ID，核对内存快照与可见性。验证两种 flush 生成仅含头的持久文件，以及关闭未发布会话后可复用 ID。两种编码均验证竞争失败、发布失败无覆盖、重试和事件读回。 |
| `SL-21` | Rust Cordis 在 CLI 命令运行期间提供 `sessionPersistence`。卸载撤销服务并终止仍存活的句柄，释放持有的 Windows 写入权，未发布的会话被释放。 | 保留已落盘和未落盘的 Rust 句柄并卸载 Fiber，验证撤销服务和旧句柄拒绝后续操作，由锁定原包重开并追加。 |

Rust 的 Core 与 CLI 使用同一服务入口。写句柄的追加已同步落盘，显式 flush 还会发布未落盘的空会话。兼容执行器也可在自己的会话命令中调用该提交边界，见 SL-27。[服务接入](../../crates/agent-core/src/persistence.rs) · [原包生命周期对照](../progress/evidence/m0.4/session-persistence-lifecycle.json)

## v4 事件接纳与关系校验

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-22` | 普通读写入口验证 v4 事件封套、已知类型的消息身份和来源、模型可见操作以及本条事件的引用。解码时展开物理引用范围。保留未知且可忽略事件及其扩展，已接纳的未知必需事件返回版本错误。已明确弃用的 PTC 和请求头结构按原包规则拒绝。 | 同一日志分别经 Rust 与原包读取，在两种编码对照消息、系统内容、插件扩展、引用范围、坏尾部和版本拒绝。确认写端在无效初始消息下保留未发布状态。 |
| `SL-23` | 在返回历史或授予续写权前回放当前代会话关系。核对回合、步骤、工具派发及修复、模型重试、开发者工具定义、压缩区间、标题引用、命令来源、子会话目录及交付水位。已打开但尚未结算的回合可恢复。 | 按锁定版 DSH 的正常打开路径，对照有效日志及逐项篡改数据。分别验证 Rust 读、续写入口拒绝坏日志并保持字节不变。有效样本续写后由原包读回。 |
| `SL-24` | 已校验的 v4 只读快照按所选文件及 Windows revision 复用。每个服务最多保留两份，写入和卸载清除对应项。读入文件期间发现 revision 变化时重选并重试。续写仍在写入权内检查磁盘，旧代迁移仍复核相关子会话。 | 在常驻实例上重复读取长会话，再由原包追加并核对更新后的快照。分别记录首次读取与常驻缓存命中时的耗时。 |
| `SL-56` | Rust 会话从经过验证的早期日志恢复回合与压缩位置。每批事件耐久提交后推进位置。已结算时直接定位后继回合；恢复中断时折叠未完成回合，并结算未完成的压缩、审批及工具。保留已记录派发和从未派发的错误区分及事件引用。 | 对照中断续跑、主动停止、空闲时的手动压缩、原包读回及待处理回合队列。千轮历史与上一试用包比较模型请求和日志。[解包恢复证据](../progress/evidence/m0.5/agent-recovery-cli-interop.json) · [分段 A/B](../progress/evidence/m0.5/agent-recovery-phase-ab.json) |

读取已落盘的完整和截断日志均执行关系校验。原生追加检查事件自身和序号，在打开文件时验证已存关系。配置快照和扩展事件中未由会话格式解释的部分按原值保留。[锁定版规则](https://github.com/deepseek-ai/deepseek-harness/tree/dsh-v0.2.2-rc.5/packages/session/session-format-v3-to-v4/src) · [互操作记录](../progress/evidence/m0.4/session-v4-admission.json)

## 完整后端验收

Rust 后端实现 `create/open/read/append/flush/close/stat/list` 契约。验证每会话单写者、读者不回退、首次发布不能覆盖其他会话、同步失败时可诊断、卸载完成后释放句柄、旧格式恢复以及切回原后端。同目录切换须等当前写端关闭后再开启另一端。Unix 需另实现并验证原包的 `flock` 及锁文件身份复核。完整插件的回归包括在 Core 中装载服务，以及由旧会话恢复并继续执行一轮。[运行时兼容要求](0001-runtime-and-compatibility.md)

Windows CLI 的默认 Rust 后端通过读写、升级、恢复、卸载、原包切换及已集成 JS 事件路径的验收。Unix 写入权与后续纳入的兼容插件按对应平台和插件继续验收。[CLI 恢复证据](../progress/evidence/m0.2/cli-interop.json)

## Profile 内选择持久化后端

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-25` | `run/history/stat/list/title` 经同一 Rust Cordis 服务使用 profile 中的 `session-persistence-jsonl`。缺省为 `rust`，`dsh` 启动锁定 npm 原包提供持久化。每次命令挂载一个后端，卸载后释放原包写入句柄与子进程。两个后端沿用同一数据根、现有物理编码和写入权。 | 在同一 profile 和同一文件中完成 Rust→DSH→Rust 三轮续跑。比对历史、统计、标题和旧代升级。原包持锁时两种选择均拒绝续写。 |
| `SL-26` | 原包进程在启动时核对包版本。大快照与追加批次经分块 IPC 完整传送。一批事件完整到达后才交给原包追加，避免把一次逻辑提交拆成几次写入。 | 拒绝不匹配的包版本。以超过单帧限制的 Unicode 样本验证原包追加和双向读回。 |
| `SL-28` | 可从装配后的 DSH profile 读取持久化和标题配置，使用 CLI 明确选定的数据根。必需条目被禁用或配置无效时，调用返回可定位错误。 | 通过常规 CLI 在空数据根按 profile 写 JSONL，用原版标题插件按定制字节上限落盘并由两种后端读回。禁用后验证日志内容不变。 |

`--profile FILE` 读取 UTF-8 JSON，可带 BOM。相对路径按 profile 所在目录解析，`--data-dir`、`--dsh-install` 和 `--persistence` 覆盖对应配置。旧命令可继续直接指定 `--data-dir`。选择 `dsh` 后，原包只返回恢复后的逻辑历史，CLI 的 `tail` 按逻辑快照显示 `complete`。原始尾部状态由 Rust 路径提供。[切换实测](../progress/evidence/m0.4/session-profile-interop.json)

可设置 `dshProfile` 为 `{ "name": "headless", "home": "./dsh-home", "patches": ["./local.patch.yml"] }`。省略 `home` 时使用 `DSH_HOME` 或内置 bundle 组合。`patches` 可省略。会话数据根仍由 `dataDir` 或 `--data-dir` 明确指定。配置中的 `session-persistence-jsonl.config.compression` 选新数据根的默认编码，`none` 写 JSONL，`zstd` 写 Zstandard。非空目录按已有编码打开。同一个配置可为 `session-title` 指定 fallback 和标题字节上限。原版插件生成的标题与 Rust 落盘接纳使用相同上限。禁用必需插件会在命令调用时返回明确错误。[装配规则](0001-runtime-and-compatibility.md#m03-dsh-profile-配置装配) · [同一配置的运行实测](../progress/evidence/m0.5/profile-interop.json)

## JS 会话事件提交

| 编号 | 要求 | 验证 |
| --- | --- | --- |
| `SL-27` | 原版 `session-title` 通过 live Session 的 `session/event` 发布改名或刷新结果。调用 `sessions.flush(session)` 后，兼容执行器将有序批次发回 Rust 持有的写句柄。以请求 ID、回调序号、服务代、会话 ID 和当前事件游标匹配。所选后端提交并 flush 后才确认。 | 在 Rust 和 DSH 后端分别修改标题。比对事件序号、来源及引用，原版重开后相同。验证空 flush、传入大历史、注入落盘失败、拒绝越权回调和重复回调。 |
| `SL-49` | 模型标题的一次操作最多依次提交临时标题、`session/title-llm-request` 和模型标题。沿用 SL-27 的请求、服务代和会话游标校验。审计记录含原包身份、已提交的单个用户消息引用、标题专用提示、路由和令牌预算。Rust 在发送辅助模型请求前确认审计批落盘。模型结果引用该次审计的同一输入和路由。 | 锁定原包和 Rust 互读 v4 审计与标题，验证输出超限时保留审计和临时标题、取消时不接受晚到结果及官方双向续写。[标题证据](../progress/evidence/m0.5/auto-title-interop.json) |
| `SL-52` | R-29 的原包作业事件在工具和步骤边界由 Rust 写入。每个 `job/registered` 绑定本次运行的会话及已授权的 PowerShell 调用。每个作业只提交一次与登记匹配的 `job/settled`。未收集通知通过 `agent/inbox/spliced` 排入下一步，写入 `user/message` 后确认给原包。正常退出及中止时，回收产生的结算在 `turn/end` 之后写入，日志写者在回收后释放。 | 通过官方持久化读回本次会话，核对作业归属、工具调用 ID、输出消费、通知的后续请求及退出顺序。覆盖显式停止和回合取消。 |
| `SL-29` | Rust 和原包的 `todo_write` 均在对应 `tool/call` 与 `tool/result` 之间按会话内递增序号提交至多一条 `todo/write`。校验调用身份、清单结构和 profile 并行限制。成功时工具结果需与已提交事件一致，禁止或校验失败的调用无清单写入。 | 通过常规 CLI 对照两种实现的结果、通知、多调用顺序和双后端读回。验证两种并行策略、授权和取消，并用同一会话完成 Rust 到原包再切回。[原生及回退证据](../progress/evidence/m0.5/todo-native-interop.json) · [原包工具链](../progress/evidence/m0.5/tool-chain-interop.json) |
| `SL-30` | 工具 IPC 的事件游标绑定当前 Rust 会话写入实例及 Node 服务代。相同实例的已确认前缀可复用，后续补齐切片。Node 检查游标和连续序号，回执游标算入原包本次已确认的写入。初始化、更换会话或执行器重启后重新发送完整历史。 | 用短与大于单帧的历史，在一个回合的多个步骤执行允许和被拒绝的调用。原包读回全部原始与新增事件。两次已授权调用之间终止 Node，再核对完整历史以及调用次数。[基准与对照](../progress/evidence/m0.5/tool-session-sync.json) |
| `SL-31` | 搜索的工作目录从已提交的 `working-directory/change` 恢复。初始工作区保留为授权边界。当前目录在工作区内且不可用时，先按 `SL-37` 提交恢复事件及通知，再提交 `tool/result`。同一会话切换搜索后端保留旧目录和工具元数据。 | 用锁定版 DSH 先写入目录事件，经 Rust→DSH→Rust 续跑并用原版持久化逐段读回。额外验证目录消失只写一次恢复事件，越界目录报错并保留历史。[对照证据](../progress/evidence/m0.5/fs-search-profile.json) |
| `SL-37` | 工作目录从已有值切换或回退时，Rust 在同一批次提交 `working-directory/change` 与 `agent/inbox/spliced`，将通知加入 `next-step`。下一模型步骤在一个批次提交队列移除、`step/start` 及带 `source.kind: working-directory` 的 `user/message`，再请求模型。重开时从已提交的 splice 恢复队列。当前 CLI 自动投递 `next-step`。 | 对照原包输出和通知文本。验证目录消失的回退、切换后立即读取，以及原包预写待投递通知后 Rust 续跑、再以原包持久化重开时只投递一次。[对照证据](../progress/evidence/m0.5/working-directory-interop.json) |
| `SL-53` | 接续已有 `next-turn` 的会话时，Rust 将新的用户输入入队，并在每个回合的首批提交中先领取已有 `next-step`、再领取队首 `next-turn`。应用 R-36 的输入顺序及取消语义。领取后的 `user/message` 保留原 ID 和来源。 | 续跑含真实原包 `subagent-settled` 通知的 v4 会话，对照原版回合及请求顺序，并覆盖失败续跑和取消未领取输入。[解包证据](../progress/evidence/m0.5/subagent-inbox-package-ab.json) |
| `SL-54` | 通过 R-37 创建子会话时，v4 文件记录 `origin: subagent`、`parentSession` 和递增的 `delegationDepth`，子描述符记录 `mode: one-shot`、`provider: spawn` 和任务标签。子会话记录授予的权限及 `approval/policy: never`。父会话先持久化来源为 `subagent-settled` 的队列消息，再由对应步骤或回合领取，投递沿用通知 ID 和子会话 ID。 | 锁定原包读回 Rust 的父子文件，核对描述符、权限、第一条调用的启动回执、忙闲队列、终止原因和重开父会话的投递次数。[解包证据](../progress/evidence/m0.5/subagent-spawn-package-ab.json) |
| `SL-57` | R-38 的原包调用返回 `command/run`、可选 `feedback/record` 和 `command/done`。Rust 在原会话写入权内检查命令 ID、事件类型、输入规范化和终态，再提交整批。`command/run` 按原包 `recordInput: false` 省略 `args`，反馈正文只出现在 `feedback/record`。命令与反馈不创建模型回合。 | 对照原包命令注册表和解包版，核对 Unicode 文本、空反馈、拒绝附件、取消、禁用和 DSH Home 覆盖。用两种持久化后端提交并由原包读回。[解包证据](../progress/evidence/m0.5/feedback-command-package-proof.json) |
| `SL-58` | R-39 的目标命令保留 `command/run.args` 原始输入。Rust 将开始、可选 `goal/change` 和结算提交到同一批次。Rust 在持有写入权时核对 ID、revision、已用轮数、目标配置、时间和允许的状态转换。原版命令工作进程只接收已有目标记录和与目标相关的已提交轮次身份。 | 原版在 Rust 创建后暂停，Rust 通过原版持久化恢复，再由原版完成。覆盖轮数上限、旧 revision、已完成目标替换以及清理墓碑。Rust 读回原版真实目标工具生成的完成和阻塞记录。[解包证据](../progress/evidence/m0.5/goal-command-package-proof.json) · [原版生成日志](../progress/evidence/m0.5/goal-round-stock-package-proof.json) |
| `SL-59` | R-40 按已提交的 `goal/change` 和 `user/message.source.kind=goal` 重放状态。只有接纳的自动轮次计数，随新回合输入写入 ID、revision 和轮次，自动回合的首个请求开始新序列。自动回合通过工具进入终态时，同时提交目标变更和下一步的结束提示。取消已接纳的自动轮次时，回合结束和目标暂停一并提交。重开丢弃没有本进程授权的已排队目标轮次，保留其他输入。 | 原包持久化和 `foldGoal` 读取 Rust 生成的状态。覆盖完成、轮数上限、取消、旧 revision、提前阻塞、重新授权和已排队的陈旧目标输入。[解包证据](../progress/evidence/m0.5/goal-round-rust-package-proof.json) |
| `SL-60` | R-41 同批提交 `command/run`、变更时的 `plan/mode`、`command/done` 及原包生成的通知和用户输入。计划状态取最近一次布尔型 `data.active`，曾经生效的记录用于判断工具披露。带文字的命令由紧接的回合从已提交 inbox 消费。审阅失败沿用正常工具失败结算。 | 对照原包命令事件和单次 Headless 续跑，检查原始事件前缀、待处理输入只交付一次、取消前的日志和退出后的计划指导。[解包对照](../progress/evidence/m0.5/plan-mode-package-proof.json) |
| `SL-61` | R-42 的 `session-log-deepseek/delivery-accepted` 记录已确认的 `sessionId`、`sessionFormatVersion` 和 `throughSeq`。水位取当前会话及当前格式中最大的回执坐标，继承的父会话记录按原有 ID 保留。`dsh_session_log` 中每个事件用已提交的 v4 原始信封，同一段从 `afterSeq + 1` 到 `throughSeq` 连续。 | 验收官方与 Rust 双向接续、版本和会话隔离、按字节分批、非 2xx 和已接收但流中断时的回执。[解包对照](../progress/evidence/m0.5/session-upload-package-proof.json) |

## 单次派生子会话

`SL-62` 有历史的 `subagent_fork` 子会话使用独立的 v4 标识和父会话关系。首次追加写入原样复制的已结束回合前缀、带 `inherited: true` 的 `session/end-seed` 和子会话自己的描述及权限记录。持久化沿用本次运行所选的 Rust 或锁定原包后端。若继承的前缀仍记录有未消费的收件箱输入，在子会话边界后提交取消这些输入，父日志继续由父会话管理。验收检查锁定原包逐条读回、只读子会话、父取消及原版接续父会话。[运行时 R-44](0001-runtime-and-compatibility.md) · [行为用例](../../tools/m0.5/subagent-inbox-interop.mjs)

## 可续跑子会话与消息

`SL-64` 子写入端先确认 v4 `subagent/descriptor` 与委托权限已持久化，再由父会话提交具名 `subagent/catalog`。父日志与子日志通过 ID、创建时间和父会话关系核对。收件人使用自己的 v4 `agent/inbox/spliced` 入队，消息来源为 `agent-message`、形式为 `relay`，并记录发送者的会话 ID。活动消息使用 `next-step`。空闲时，已有 `next-turn` 队列则把消息加入队尾，否则以 `next-step` 唤起新回合。中断保留未领取消息，下次唤起按队列顺序领取。锁定官方 CLI 可接续使用其已知工具的兼容子会话。[运行时 R-60](0001-runtime-and-compatibility.md) · [顺序与双向续跑对照](../progress/evidence/m0.5/subagent-message-package-proof.json)

## 工作流记录

`SL-65` 前台工作流使用原包的 `tool-workflow/run-start`、`agent-start`、`agent-end` 和 `run-end` 记录。子会话各自使用 Rust 写入的单次委托头、父会话 ID 和委托权限。父日志由 Rust 在全部子任务释放后提交一批工作流生命周期事件，保持原包序号和时间。批次绑定到仍处于活动状态的 `workflow` 工具调用，子记录只接受该次调用创建的 ID。取消写入 `cancelled` 终态后结束父回合。工作流结果根据 R-63 送回其调用方。验收用锁定原包逐条读回，并用官方 CLI 接续父会话。[运行时 R-63](0001-runtime-and-compatibility.md) · [读回与续跑用例](../../tools/m0.5/workflow-headless.mjs)

`SL-66` `run_code` 的 `tool/ptc-dispatch-start` 与 `tool/ptc-dispatch` 绑定同一活动根调用和当前会话。Rust 验证连续游标、内嵌调用 ID、授权工具名、参数及结算匹配。程序内 `team/task` 只在已开始的当前创建或更新调用下提交，并遵循任务版本和修订校验。Rust 在原包收到成功回执前持久化每批。只有根工具结果进入模型消息表面，内嵌结果作为 v4 事件保留。原包读取 Rust 会话及继续回合是验收范围。[运行时 R-65](0001-runtime-and-compatibility.md) · [读回与续跑用例](../../tools/m0.5/ptc-headless.mjs)

内嵌文件访问必须等到所属的 `tool/ptc-dispatch-start` 已持久化。Rust 使用已记录的工具名与参数建立该次文件访问，拒绝重复使用已完成的 ID。写入和编辑的成功结算须有 Rust 已提交的文件变更。未进入文件访问阶段的参数和授权失败仍可按原包格式记录错误结算。[运行时 R-73](0001-runtime-and-compatibility.md) · [文件读回与续跑用例](../../tools/m0.5/ptc-headless.mjs)

`SL-67` 结构化工作流子任务沿用 v4 的 `tool/call`、`tool/result` 与 `turn/end`。`structured_output` 的成功结果定位到同一子会话内已提交的调用参数。子回合正常完成才交付结果。原始参数文本经 IPC 送给锁定原包解析，保留 JSON 对象的属性顺序。后续工具的拒绝和子任务取消沿用对应的已提交结果及终态记录。[运行时 R-66](0001-runtime-and-compatibility.md) · [工作流对照](../../tools/m0.5/workflow-headless.mjs)

`SL-68` 后台工作流在创建作业的工具结果前提交 `tool-workflow/run-start` 和 `job/registered`。Rust 在后续工具及步骤边界验证原始根调用、子会话 ID 和工作流状态，再提交后续生命周期。每项结算须匹配原有作业登记。主动停止的作业记录 `killed/kill`。父会话退出时，被回收的作业在父 `turn/end` 后记录取消的 `run-end` 和 `killed/teardown`。结果通知沿用 `SL-52`，由同一个作业注册表跟踪消费。父子记录由锁定版持久化插件读回验收。[运行规格](0001-runtime-and-compatibility.md#后台工作流基线与接入要求) · [行为用例](../../tools/m0.5/workflow-background-headless.mjs)

## 反馈提交与上报

`SL-63` Rust 按 R-38 原子提交 `command/run`、`feedback/record` 和 `command/done` 后，才可将截至新反馈记录的已提交日志前缀交给 R-46。交接保留 v4 信封、Session 头和真实继承事件数。释放写入权后，其他进程可继续追加会话，已交接的前缀范围保持固定。重开历史会话不会重发旧反馈。原包处理队列、HTTP、字节分页与退出。验收用锁定原包逐条读回，并通过暂停收集器响应验证并发写入隔离。[运行时 R-46](0001-runtime-and-compatibility.md) · [行为用例](../../tools/m0.5/feedback-telemetry-interop.mjs)

路由绑定到一次实际已挂载的插件操作及其活 Session 对象。Node 恢复视图中的本地续跑标记留在视图内，原始提示引用沿用持久化序号。回调失败会结束当前插件调用。已经确认的事件保持可读。独立插件接入时需要通告其授权写入的事件类型及引用规则。[实时路由实测](../progress/evidence/m0.4/session-live-interop.json)
