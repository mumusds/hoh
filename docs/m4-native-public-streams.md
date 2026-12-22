# M4 原生公开流字段来源

本表是 M4-T09 的实现依据，须与产品测试一起阅读。录制与合成夹具均不代表本次 live 验收。
逐文件版本、路径、来源及 SHA-256 见 [来源清单](m4-native-public-stream-sources.json)。
字段白名单不递归复制整个原生对象。未知版本或缺少对应通知时报告 unsupported；
没有用量、成本或上下文容量时保持 null，不从进程存活推断。

| 模式与来源版本 | 原生通知 | 允许读取的 JSON 路径 | 公共含义 |
| --- | --- | --- | --- |
| Claude stream-json 2.1.317、2.1.318 | assistant | `/uuid`、`/message/id`、`/session_id`、`/parent_tool_use_id`；`/message/content/*` 仅 `type=text` 的 `text`，或 `type=tool_use` 的 `id/name/input`；主循环（`parent_tool_use_id == null`）的 `/message/usage/{input_tokens,cache_creation_input_tokens,cache_read_input_tokens}` | 助手正文、工具开始；input 逐字段筛选，非递归公开；按（会话，`message.id`）登记首次出现，由最新一条主循环消息决定上下文已用量（不在 assistant 帧发布 usage） |
| 同上 | user | `/uuid`、`/session_id`；`/message/content/*` 中 `type=tool_result` 的 `tool_use_id/content/is_error`，仅 text 内容 | 工具结束／公开结果；不公开内部提示词的 user 回显 |
| 同上 | result | `/uuid`、`/session_id`、`/usage/input_tokens`、`/usage/output_tokens`、`/total_cost_usd`；`/modelUsage/<model>/contextWindow`、`canonicalModel` | 结束时真实记账用量与 `context_used`（本会话在最近一次 `compact_boundary` 之后最新一条主循环消息首块的 `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`；缺项、溢出或会话冲突时为 `null`，不沿用更早的值）；单模型 `modelUsage` 与样本模型一致时给 `context_limit`，否则 `null`；结束之前未知 |
| Claude stream-json 2.1.317、2.1.318，max-turns-error 录制 | result 且 is_error=true | `/errors/*` 仅字符串，经去敏 | 公开错误；用量仍单独保留 |
| Claude stream-json 2.1.317 至 2.1.346 | system / init | `/type`、`/subtype`、`/uuid`、`/session_id` | 只用 `session_id` 作本流的原生会话身份，核对上下文样本；不产生公开活动、用量、模型或时间，仍只有既有的未映射诊断 |
| 同上；compat 合成夹具 | system / compact_boundary | `/uuid`、`/subtype` | 显式压缩活动；其它 system 字段不公开 |
| Codex App Server 0.166.0 | item/started、item/completed | `/params/threadId`、`turnId`、`item/id`、`item/type`；`agentMessage` 的 `text`；`commandExecution` 的 `command/status/aggregatedOutput/exitCode` | 稳定消息、工具边界及结果 |
| 同上，原生 ServerNotification schema | item/agentMessage/delta | `/params/threadId`、`turnId`、`itemId`、`delta` | 同块追加；通知没有 offset 时用持久接收序号，不能伪称 provider offset |
| 同上，compat 合成夹具及 schema | thread/tokenUsage/updated | `/params/threadId`、`turnId`、`tokenUsage/total/{inputTokens,outputTokens,totalTokens}`、`tokenUsage/last/totalTokens`、`modelContextWindow` | 显式记账用量（`total/*`）与当前上下文已用量（`context_used = last/totalTokens`，`context_limit = modelContextWindow`）；不读取 reasoning 内容 |
| 同上 | item/started、item/completed，item.type=contextCompaction | `/params/item/id`、`/params/threadId`、`turnId` | 显式压缩活动 |
| Codex App Server 0.166.0，原生 ItemStarted/ItemCompleted schema | collabAgentToolCall、mcpToolCall、dynamicToolCall | `/params/item/id`、`type`、`tool`；`arguments` 仅 command/file_path/path；MCP `result/content/*/text` 仅 type=text；dynamic `contentItems/*/text` 仅 type=inputText | 工具开始/结束；collab 只记录 handoff 边界，不公开 prompt、agentsStates 或内部输出 |
| 同上，ErrorNotification schema | error | `/params/error/message` 经去敏 | 明确错误诊断；不公开 additionalDetails |
| Codex exec 0.166.0 | item.started、item.completed | `/item/id`、`type`；agent_message 的 `text`；command_execution 的 `command/aggregated_output/exit_code/status` | 消息、工具开始和结束；无 steer 或在线 context 能力 |
| 同上 | turn.completed | `/usage/input_tokens`、`output_tokens` | 结束时累计记账用量；`context_used` 与 `context_limit` 均为 `null`（累计值不作上下文占用） |
| Codex exec 0.166.0，exec-turn-failed 录制 | error、turn.failed | `/message` 或 `/error/message`，经去敏 | 公开错误诊断 |
| Pi RPC 1.5.0、1.6.0 | message_update | `/assistantMessageEvent/type`、`contentIndex`、`delta`，仅 text_delta | 文本增量；thinking delta 不公开；消息编号来自接收顺序，不伪造原生 ID |
| 同上 | message_start、message_end | `/message/role`、`responseId`、`stopReason`；`/message/content/*/text` 仅 type=text；`/message/usage/input`、`output`、`totalTokens`、`cost/total`、`/message/model` | 助手消息及最终用量；`stopReason` 为 `aborted`/`error` 时 `context_used = null`（不沿用、不报 0），否则 `usage/totalTokens > 0` 为 `context_used`、其余 `null`；`context_limit = null`（`missing_limit`）；system/user 内部提示词不公开 |
| 同上，compat 合成夹具 | tool_execution_start、tool_execution_end | `/toolCallId`、`toolName`、`args` 白名单；`/result/content/*/text` 仅 type=text、`/isError` | 工具开始与结束，公开结果 |
| Pi RPC 1.5.0、1.6.0，rpc-invalid-model / rpc-abort 录制 | response(success=false)、message_end | `/error`、`/message/errorMessage`，仅字符串，经去敏 | 公开错误或中断原因 |
| 同上，compat 合成夹具 | compaction_start、compaction_end | `/type` | 活动；沿既有 agent_settled 结束判定 |
| Claude stream-json 2.1.317、2.1.318 | wait 活动 | unsupported（已录制协议与 schema 无原生 wait 字段） | 明确 unsupported，不从进程存活或静默推断等待活动 |
| Codex App Server 0.174.0（`codex-app-server-v2`，M4-T11 S2-b'，CR-054） | item/started、item/completed、item/agentMessage/delta，item.type=agentMessage | 0.166.0 的路径之外：`item/phase`（第一帧决定流式或扣留）、`item/moderation`（只在 `item/completed` 由严格读取器读取展示判定；`display.mode`/`version`、annotation/replacement/reason 的 `kind` 与类型校验）；`protectionType`、`trustedAccess`、`promptWellbeingResults` 只校验不读出 | final_answer 及缺失/null/枚举外相位扣留到 `item/completed`：show 整段、hide 替换通知（替换类别）、block 拦截通知（原因类别）、无法识别时无类别拦截通知加诊断；完成未到则仅缺口；commentary/partial_answer 照旧流式，完成时被限制则不完整加缺口 |
| 同上 | 其余通知与工具、用量、错误 | 与 0.166.0 行相同；`contentTokenCount`、`environmentId` 不读取 | 与 `codex-app-server-v1` 相同 |
| Codex App Server 0.166.0 | wait 活动 | unsupported（已锁定 ServerNotification schema 无原生 wait 通知） | 明确 unsupported，不从进程存活或静默推断等待活动 |
| Codex exec 0.166.0 | wait 活动 | unsupported（exec JSONL 录制无原生 wait 帧） | 明确 unsupported，不从进程存活或静默推断等待活动 |
| Pi RPC 1.5.0、1.6.0 | wait 活动 | unsupported（known-frames 与录制无独立 wait 活动帧；`auto_retry_*` 仅记重试活动） | 明确 unsupported，不从进程存活或静默推断等待活动 |

原生 session_id/threadId/turnId 由既有 adapter 校验；公开记录的 HoH session/role/epoch/config/spec 从持久 Attempt 取值，不直接把原生 session 字符串当 HoH 身份。

这些白名单已接到 adapter → runner → Persistence；四种模式均由 integration 中的产品 runner fixture 驱动。
Claude stream_event、Pi auto_compaction_*、各版本缺失的 wait 活动和表外字段保持 unsupported/unmapped，在 attempt 的每条原生流内按 `(activity, frame_kind)` 聚合计数（`activity` 为诊断类别，如 `private_or_unmapped_native_frame`、`public_stream_unsupported`），记录 `activity`、`frame_kind` 与 `count`。
聚合诊断的 `count` 是累计最新值，不是增量：首条为 1，流结束时的汇总条给出该 `(activity, frame_kind)` 的累计总数，两条不能相加。
Pi auto_retry_start/end 采用版本化 known-frames.json 中的显式类型，只保留活动标记。
自 M4-T11 S1-d（ADR-043 决定 1）起，是否输出原生公开块不再按版本字符串判断，原来的补丁号白名单已删除：只有当前实现经自身 compat 判定 Verified、清单项记录的 transport 等于本次探测的 transport，且实际运行 transport 自身的公开组唯一一族全 PASS 才授权；codex 清单为 App Server 而本 turn 走 exec 时另须同一实现的 exec 补充核心组（`supplemental/exec/request_conformance` 与六类 `supplemental/exec/replay/<class>`）全 PASS。其余情形（无清单、仅探测、旧套件摘要、同版本异 hash、跨 transport 证明、公开组未全 PASS 或族不唯一）一律为 `public_stream_unsupported`（与上文相同，在 attempt 的每条原生流内按 `(activity, frame_kind)` 聚合计数；首条正文写明版本、transport、族候选、实现 hash、套件摘要、核心判定与失败/NOT_RUN/缺失用例，结束汇总只给累计数），不推断兼容，不改变已有 compat 判定。上表的版本是映射的参考来源，不是准入白名单。exec 补充请求符合性要读被测实现的 `codex exec resume --help`，但 0.166.0 和 0.171.0 都还没有录制这份帮助。测试中的 fake codex 因此用一份手写的最小帮助 `tests/fixtures/synthetic/codex/exec-resume-help.synthetic.txt` 应答，不再借用录制的 `exec --help`。这份帮助的文件名和同目录的 `provenance.synthetic.json` 都标明它是 synthetic、未录制；它只声明产品续接 exec 回合时传入的 `--json`、`--dangerously-bypass-approvals-and-sandbox` 和 `-m, --model`。真实的 `exec resume --help` 在 M4-T11 S2 录制（只取帮助，不调用模型）；在此之前，补充分支在真实 0.171.0 上是否成立仍未验证。

公开工具参数和输出仍需要凭证模式去敏，并在事件标出 redacted；auth/env、系统提示词、
thinking/signature、reasoning item、Pi sections/toolsAdded 等不进入公开块或对象。
原生审计日志沿原有受控路径保存，本表不授权把原始日志直接提供给 Focus。

产品 runner 的合成工具夹具来源如下。每行的完整 hash 与上述字段路径表一起构成版本映射；其它录制与 schema 的完整 hash 在来源清单中。

| 模式 | 支持版本 | 工具夹具 SHA-256 |
| --- | --- | --- |
| claude | 2.1.317, 2.1.318 | `a7f06110e8bec9c9c12ce1c7b24cb8321082acc78155b896aad1f828fdbcf8c5` |
| codex | 0.166.0 | `b68ac4bddcd639c29836d0340f97d8755c76f9d5c54723acd3155e74b9eb3ccf` |
| codex-exec | 0.166.0 | `c84f3f02ff65fd307a65a42f47f083276358f01f71a530347a0a5838e7aaebbe` |
| pi | 1.5.0, 1.6.0 | `692491af0d6a4560f0c0fd67509f0fa0739ed5b23b8dd35256e0a13853d5de3e` |

公开正文按 UTF-8 字节计数：≤16 KiB 可放入事件；较大正文以 ≤1 MiB 段封口，经过
fsync → rename → 目录 fsync → artifact 登记，才写引用事件。流式文本增量按 CR-028 §2.2
在 ≤50 ms 或 16 KiB（先到即提交）内合并，工具与块边界立即冲刷；任何后续帧（含未映射帧）先冲刷已到期的合并文本。

流式去敏（DC-M4T09b）：每个块中最后一个换行之后的字节不发布，直到换行到达或块结束（完成帧、进程结束、取消或放弃）。
因此工具边界、不可合并帧和 50 ms 定时器只冲刷到最后一个换行为止。
整行与结束时的尾部都与批量路径共用 `redact_into` 去敏实现，所以只要每行（含换行）短于 32 KiB，无论增量如何切分、何时冲刷，
同一块发布正文的拼接都等于对全文的批量去敏结果，跨模式输出一致。
长行（M4T09R-400）：未结束的一行积累到 16 KiB 加保留窗口 W = 16 KiB（共 32 KiB）时，只发布比最后 W 字节更早的部分，
最后 W 字节继续保留；每次关键词检查都包含整个保留窗口。确切上界：行结束之前，一个字节只有在它之后至少已有 W 字节
无关键词的同行文本时才会提前发布，所以凭证之后 W（16384）字节内结束的关键词总能让它被去敏；只有比关键词结尾早超过
W 字节的部分可能已经原样发布，无法收回，该行其余部分（保留窗口和后续字节）替换为 `[redacted]`。
若关键词在提前发布之前就已出现，整行只发一个 `[redacted]`，其余字节直到换行都不发布。
`redacted` 表示该段被去敏改写过，即该段带有去敏引入的 `[redacted]` 标记；标记所代替的字节即使在之后的段才到达也不再发布，
这些段不因此标记；被去敏行的换行按原样发布，不标记。块只保留未结束的尾部（少于 32 KiB 加一次推送的长度）、
已接收长度与摘要，不保留全文。
去敏器在插入标记时记录其字节区间，按区间与分段的重叠判定 `redacted`；标记跨段时两段均标记，所有标记字节原样保留。agent 自带的同名 `[redacted]` 字面量不因此标记。
时间线次序（M4T09R-505，留给 T05/T06 渲染）：没有换行的增量之后紧跟工具边界时，被保留的文本在工具事件之后才发布；
块正文与偏移正确，但文本与工具在事件序列中的先后可能与原生顺序、批量模式不同。渲染时同一块的文本按
`block_id`/`first_offset` 归并，不按事件 seq 推断文本与工具的相对位置。
对于标为完成且 `first_offset > 0` 的消息和工具结束部件，排水在写入前核对本 Attempt 的已提交前缀。
按 `(native_stream, block_key, stream)` 记下从零起连续覆盖的字节数；实际事件的种类、块、流、偏移、长度和
SHA-256 均须匹配。重放完全落在前缀内的相同部件不重复推进。部分重叠、缺段、丢弃或匹配失败会中断该前缀。
同一原生流的同一块有 gap 时，块内所有流都失去完成资格。排水在每次准备写入前检查尚未结算的整条队列，
包括批内完成部件前后的 gap、暂存部件和仍在通道中的部件。发送时丢失或取消的 gap 当时就打断该块。
若本批已有同一原生流、同一块的部件，先结算该批，再决定后续部件能否标为完成。
单写、组写和结束接管都在写入事务内按实际 `block_id` 核对已有的 `public.gap`，包括本事务先前写入的行，
与原生键重放的次序无关。writer 不会把已降级的部件改为完成，单写和组写在提交成功后返回实际存储的 `complete`。
同一块的事实按提交顺序记录，生产者在完成行提交后才发出的 gap 不追改该行。
前缀按最近使用顺序保留至多 256 项，三个键字段合计超过 512 字节时不记入。另保留至多 256 条块级缺口记录，
不会随前缀淘汰。容量耗尽后若出现无法记下的新缺口，本次 Attempt 余下所有依赖前缀的完成部件都降级。
若块有缺口、前缀缺失、已中断或长度不等于完成部件的起点，则改存 `complete=false`。无论排水还是 writer
作出降级，每个降级的完成部件只计一次 `downgraded`，不增加丢失字节数。首段、控制事实和
`final_answer_replaced` / `final_answer_blocked` 通知不受此检查影响。

段的出现身份是 `(block_id, stream, first_offset)`，相同内容可复用一个 artifact。接收队列为 64 项，
包括持久化中的正文总配额为 1 MiB；仅 `DB_BUSY` 触发背压重试与本地阻塞计时，
`StorageLowSpace`、`DB_FULL`（状态库已满）及其它写入错误都丢弃该正文并继续运行，不让存储拖住 agent。
被丢弃的正文由一条内联 `public.gap` 占据它的位置，并带 `stream`、`first_offset`、`received_offset`、
`dropped_bytes` 与原因。所有 `public.gap`（内联丢弃、原生流未完成 `native_stream_unfinished`、Attempt 中断、
进程结束的丢失与排水丢失）都由持久化层的同一个构造函数生成（DC-M4T09c）：它与 `public.message` 绑定相同的
attempt、run、task、role、role_epoch、session、config_revision、spec 与 current，并带 `reason` 与 `complete=false`；
进程结束的 gap 在 Attempt 结束事务里生成，current 为 false。因此每种 gap 在 `ui_event_index` 中都与该 Attempt 的公开块
同一 session，会话筛选的 Focus 能看到它。源码守卫测试禁止在别处构造 `public.gap`。gap 本身最多尝试 3 次（间隔 50 ms、100 ms，合计远小于一个 quiet 周期），
所以 gap 可能比后续正文晚一些出现；仍写不进时，这次丢失被计数，并写进进程结束时的 `public.gap`
（`reason=public_output_lost`，带 `first_dropped_offset`、`unrecorded_parts`、`dropped_bytes`；`unrecorded_parts`
只是上界时另带 `unrecorded_upper_bound`，见下）。
Attempt 结束事务扣除本事务确认已修复的丢失量后，若各项计数均为零，就省略进程结束时的 `public_output_lost` 缺口（P4E-Q1，PK4E-R-104）。
若 `executor_lost` 的对账结果为 `Unreaped`，则不保留结束缺口，之后 Attempt 结束时也不记录排水的丢失计数，但若已有部件提交，仍会写入 `interrupted` 缺口（已知限制 PK4E-R-130，推迟到 M4 低优先级批次处理）。
原生 `public.gap` 可带 `withheld_bytes`，记录未公开的字节数。`native_tool_output_line_withheld`、
`native_tool_output_mismatch`、`native_tool_output_unfinished` 均为 gap 的原因值。若这条 gap 也丢失，
只计一条未记录部件、零字节；扣留数量不进入 `dropped_bytes`。
诊断失败不终止排水，排水消失时原生 stdout 读取与取消继续可达，此后未发布的帧数同样计入结束 gap。
只有 inactivity 暂停 `DB_BUSY` 本地阻塞时间，已累计的 quiet 时间保留；进程结束、取消、期限和预算继续推进。
进程结束后最多等待公开队列一秒，未完成则在原结束事务中写 gap，并附上排队未写的部分；恢复也保留已提交正文并写 gap。
FLAKE-25：排队未写的 gap 是无正文事实，结束事务以排水原本使用的同一原生部件身份补写；排水先提交过就不重复。
同样接管登记、生成的诊断/帧计数、所有空部件（含空消息、完成标记、工具边界和活动）及生成的
`final_answer_replaced` / `final_answer_blocked` 通知；空部件只带元数据或边界，不带原生正文。
FLAKE25-R-100：若同一 Attempt、原生流、块（`block_key`，增量与完成帧的 `native_item_id` 可以不同）前面仍有
排队未写的正文，则该块的 `complete=true` 部件无论是否为空都不移交结束事务补写；正文和完成部件都继续计入
`unrecorded_parts`，完成部件也不进入 F3-05 的已写扣减快照。其它无正文事实照常接管。
排除这些部件之后，可移交的完成标记仍须通过同一前缀检查。核对时只按写者返回的已提交事件更新前缀，
核对中断时移交的此类标记一律降级，结束事务不会恢复其完成标志。已丢失的结束事实最多保留 4,096 条，
溢出时淘汰最早的一条，结束 gap 在有淘汰时附 `facts_evicted`。这些部件在丢失时已计入，淘汰不重复累计。
普通正文（包括原生错误文本）仍不在结束事务补写，继续计入结束 gap。结束 gap 的 `unrecorded_parts` 和 `dropped_bytes` 扣除该事务实际
确认已写的保留部件（F3-05），错误 epoch 或未写部件不扣除。使用本事务读取的保留快照，后续保留或淘汰不会改变该计数。
取消不走这一秒：宿主中止该 attempt 的 runner（`crates/hoh-app/src/host/control.rs` 的 `cancel` 对在途任务 `task.abort()`），公开写入的 drain 随之被丢弃（`crates/hoh-app/src/host/public_stream.rs` 的 `Drain` 的 `drop`），所以中止之后智能体的帧既不落库也不计数；该 attempt 的 `interrupted` 缺口（`reason` 为结束状态 `CANCELLED`，hoh-core `persistence/public.rs` 的 `interrupted`）不带 `unrecorded_parts` 等任何未记录计数。
这一秒里排水用前 800 ms，余下时间向写者核对排队的部分哪些已经提交（DC-C5SSE-END）；核对在一秒内得到回答时计数精确，
结束 gap 与以前相同。没有得到精确回答时，结束 gap 另带 `unrecorded_upper_bound`，值写明原因（`reconciliation_deadline_passed`、
`reconciliation_failed: …` 或 `reconciliation_unavailable`），表示 `unrecorded_parts` 只是上界；host 同时在 stderr
（`.hoh/host.log`）写一行 `hoh host: the public stream of <attempt> ended with unrecorded_parts=<n> as an upper bound:
unrecorded_upper_bound=<原因>`。结束事务补写事实后，剩余计数若仍非零，保留这个上界原因；若全部已写、剩余为零，
持久化的结束 gap 不再带上界标记。host 的这行诊断描述补写之前的排水核对结果。
读取被放弃时不再等待：已合并和被保留的文本（按上述规则去敏）与 `native_stream_unfinished` gap 以不阻塞方式送入队列，
放不下的部分计入结束 gap；放弃时尚未送入队列就被取消的一批（M4T09R-501）同样计入。丢失账本依赖单一发布者：
每个队列只有 stdout 读取任务发布、只有一个排水任务按队列顺序结算（M4T09R-504）。
适配器原有帧大小限制继续生效，超限、截断或缩减的帧明确写 gap，不能标为完整文本。

SendInput 在原接受事务中按 input_id 保存 CR/LF 规范化的原文，文件投递提示不能替代它。
角色取显式目标或已解析问题的目标，默认路径为 commander；无 Attempt 时不伪造 Attempt 身份。
对象预检低空间返回唯一的 503 STORAGE_LOW_SPACE，接受事务不留下 commands/input/public 行。
携带已接受 `input_id` 的原生 user 回显关联原块而不重复；无法核对的回显记明 `source=native_echo` 诊断，不冒充新用户提交。
注意：已锁定的原生来源（录制、schema 与 compat 夹具）都不携带 `input_id`，所以目前没有可关联的原生回显，
原生 user 回显一律保持私有；上述关联路径只由注入 `input_id` 的测试覆盖。
原生同 ID/接收 offset 重放不重复；停止或旧 epoch 的历史输出保持原身份且 current=false。

验证使用 `test_011_05_*` / `test_013_05_*`。故障夹具把唯一 marker 注入 auth/env/内部提示词/推理字段，
并把带凭证行的大工具输出落到对象后核对去敏。它是 product fixture 自测，非 live 或独立验收。

工具结束不隐去失败：Claude `is_error`、Pi `isError`、Codex `status=failed` / 非零 `exitCode`（exec 为 `exit_code`）映射为 `activity=tool_error`。`complete` 只表示该公开段已结束，不代表工具成功或验收通过。

## S1-b：当前版本的只读文件工具录制（候选，待 S1-c 核对）

M4-T11 S1-b（ADR-043）为当前安装各录了一个已认证、只读文件工具成功回合，并保存 help、provenance、known-frames
（Codex 另存新 schema）。**本节只登记来源与候选，不改变上表的版本映射**：上表仍只描述原版本，`public_stream.rs` 的
版本判断与 `known.rs` 未改。新版本能否共享已有族的字段映射，由 S1-c 的公开组按 ADR-043 决定 2 逐项核对，S1-d/e
接线后才可能获得公开授权；录制只是产品回归输入，不是本候选的 live 验收（ADR-043 不变量 4）。

录制方法：`record.py --cases`（见 `tests/fixtures/protocol/README.md`）。每个 case 在临时仓库写入本任务独有随机内容的
文件，提示词不含该内容；校验要求该文件的工具开始与成功完成，且恰有一条、也是最后一条回复等于该内容。Claude 子进程设
`DISABLE_AUTOUPDATER=1`、`DISABLE_UPDATES=1`；Codex 的全部进程在独占测试槽内运行；Pi 不经用户 launcher，直接以
node 运行已解析的包入口，环境不含 `PI_MANAGED_INSTALL_ROOT`，自有 agent dir 与 TMPDIR，关闭版本检查与遥测，并在
私有挂载命名空间内只读绑定用户 `auth.json`、只读挂载 `~/.pi`（每个 Pi 子进程的报告见 `provenance.json` 的
`launch.children`，运行中入口的 `/proc/<pid>/environ` 见 `meta.json` 的 `final_entry_environ`）。录制之后的 fix round 1
（2026-12-02，T11S1B-100..104）只收紧了录制器：显式 `--propagation private`、`setpriv --no-new-privs`，子进程报告增记
real/effective/saved uid 与 gid、有效能力和 `no_new_privs`，并核对运行中入口在该 case 的 scope 内；缺报告、隔离不符或探针
非零退出立即按隔离/探针错误终止。上述录制早于这些检查，未重录，其校验器在收紧后仍全部通过。实现与 help 的
SHA-256 在录制前后各测一次且相同（`identity_before/after`、`help_files`）；四份录制的 `stdout.jsonl` SHA-256 如下，其余文件（help、
schema、known-frames）见来源清单与 `compat-manifest.json`。

| 录制（`tests/fixtures/protocol/…/stdout.jsonl`） | SHA-256 |
| --- | --- |
| `claude/2.1.333/read-file-success` | `566c6888f74678e90e7f16a020c762985737155372982bfbcf94b602e5f4d082` |
| `codex/0.171.0/app-server-read-file-success` | `29772de5d4abe9d112d08edccd820445ba809a22d74de31125180c83b1640e03` |
| `codex/0.171.0/exec-read-file-success` | `78a5a81defdddbff67aa1e868504a0206e7a3ae49a994121b71b57c7568aacab` |
| `pi/1.6.1/rpc-read-file-success` | `91ad7cfc6dd127759b656f3eb0f361f3a9d9f30e1fdab187706a9fd065e23c44` |

| transport / 版本 | 录制（有效性、尝试） | session / 实际模型 / 用量 | 候选族（待 S1-c 核对，非已验证） |
| --- | --- | --- | --- |
| Claude stream-json 2.1.333 | `claude/2.1.333/read-file-success`：valid，第 1 次，无重试 | session `31ae1ec1-18c1-49c7-9726-084d4366066f`；`claude-opus-5-5`（init 与 `modelUsage` 相同）；input 4、cache 创建 6345、cache 读 29502、output 135，`total_cost_usd` 0.0593764，`num_turns` 2，`system/api_retry` 0 | `claude-stream-json-v1` |
| Pi RPC 1.6.1 | `pi/1.6.1/rpc-read-file-success`：valid，第 1 次，无重试 | session `01a236a6-43ab-7703-97bb-669204ce7120`；`zai-coding-cn` / `glm-5.4`，thinking `max`；两条 assistant 消息 input 1318/1381、output 32/28，cost 0，`auto_retry_*` 0 | `pi-rpc-v1` |
| Codex App Server 0.171.0 | `codex/0.171.0/app-server-read-file-success`：valid，第 1 次，无重试 | thread `01a236c9-9c2b-7ef1-9c11-2c1bfb263130`；thread/start 报 `gpt-6-astra`（provider `openai`）；末次 `thread/tokenUsage/updated` total input 36428（cached 18048）、output 92，`modelContextWindow` 258400；`error` 通知 0 | `codex-app-server-v1` |
| Codex exec 0.171.0 | `codex/0.171.0/exec-read-file-success`：valid，第 1 次，无重试 | thread `01a236c9-d60e-78f3-b86d-801d76a2edeb`；exec JSON 不报模型（unknown）；`turn.completed` usage input 36422（cached 35200）、output 88；顶层 `error` 帧 0 | `codex-exec-v1` |

录制所见字段（与参考录制比较，供 S1-c 的 `reviewed_keys`/封闭比较；不是映射结论）：

- Claude 2.1.333 对 2.1.318（`tool-success`、`success`）：assistant/user/result 信封键与 `message` 键相同；`result` 新增
  `written_at`，`system/init` 新增 `sandbox_enabled`、`served_by_anthropic`、`written_at`；本次成功的 Read
  `tool_result` 块不带 `is_error`（2.1.318 录到的是 Bash 结果，带 `false`；差异来自工具还是版本未区分，缺失时不能猜成功），
  `content` 为字符串；`result.modelUsage.<model>` 值对象键集不变（含
  `contextWindow`、`canonicalModel`）。`rate_limit_event` 仍在 `result` 之前；`--help` 的选项集合与 2.1.318 相同。
- Pi 1.6.1：首次录到工具帧——`tool_execution_start {type, toolCallId, toolName, args}`、`tool_execution_end
  {type, toolCallId, toolName, isError, durationMs, result{content, structuredContent}}`；`message_update` 的
  `assistantMessageEvent` 含 `toolcall_start/delta/end`；`message_start/end` 含 `role=toolResult` 消息
  （`toolCallId, toolName, isError, durationMs, content, timestamp`）；成功的 assistant `message_end` 无
  `errorMessage`。上表的 Pi 工具映射原来自合成夹具，`durationMs`、`structuredContent` 等须在 S1-c 逐一归入 mapped
  或 reviewed_ignored。隔离环境下的 `--help` 没有用户扩展的参数（未加载扩展），内置选项与 1.6.0 相同。
- Codex App Server 0.171.0 对 0.166.0（`app-server-turn`、`app-server-interrupt`）：agentMessage 的 `item/started` 与
  `item/completed` 都带 `moderation`（本回合为 `null`）及 `startedAtMs`/`completedAtMs`；`item/completed` 的 params 新增
  `contentTokenCount`；commandExecution 项（0.171.0 首次录到完成帧）含 `commandActions`（`type=read`，带 `name`/`path`）、
  `source`（`unifiedExecStartup`）、`startedAtMs`/`completedAtMs`、`durationMs`；`mcpServer/startupStatus/updated` 新增
  `environmentId`，`account/updated` 新增 `reason`；操作者 `~/.codex/config.toml` 的弃用键使 App Server 发出 `configWarning`
  与 `warning` 通知，另有 `remoteControl/status/changed`。`moderation`/展示语义仍须按 ADR-043 决定 4 先审定，本录制只说明
  正常回合的 `moderation` 为 `null`。schema 导出 331 个文件（0.166.0 为 321），树 hash
  `b42f63c060fe28d3a5330fa1e7ccdc02dbe4d187bf0ed8701e034c2e31786f18`（manifest 的 `app_server_schema_tree_sha256`）。
- Codex exec 0.171.0：`turn.started` 之前有两条 `item.completed`，其 item 为 `type=error`，正文是上述配置弃用警告，回合随后
  正常完成——exec 的 error item 不能一律当作回合失败。command_execution 的开始/完成字段（`command`、`aggregated_output`、
  `exit_code`、`status`）与 `exec_events.rs` 类型源一致（两版字节相同，R §4.2）。`codex exec --help` 新增 `--remote`、
  `--remote-auth-token-env`、`--trust`；`codex --help` 与 `codex app-server --help` 的选项集合不变。

known-frames 由 `record.py` 的规则生成（`claude_known_frames`、`codex_known_frames`、`pi_known_frames`）：

- Claude 2.1.333：97 键。相对 2.1.318 的 92 键新增 `system/late_allow_not_run`、`system/shell_cwd`、`system/ui_audio`、
  `system/ui_notify`、`system/ui_notify_cancel`、`system/voice_call_talk`，缺 `system/hook_callback`（2.1.333 中
  `hook_callback` 只作为 control_request 的 subtype 字面量出现）。2.1.318 的可执行文件已不在本机，规则无法在其上重放；
  顶层类型沿用 2.1.318 表中仍以 `type:"…"` 字面量出现的键。
- Pi 1.6.1：26 键，与 1.6.0 完全相同。同一规则作用于本机 1.6.0 包与 1.6.0 录制时逐项（含 sources）复现已提交的
  1.6.0 表；两版的 `dist/core/agent-session.d.ts`、`pi-agent-core/dist/types.d.ts`、`docs/json.md`、`docs/rpc.md`、
  `docs/rpc-extension-ui.md` 字节相同。
- Codex 0.171.0：App Server 通知 87 个（0.166.0 为 85；新增 `thread/search/partial`、`thread/section/changed`，无删除），
  服务端请求 10 个不变，exec 的 8 种类型不变；同一规则作用于已提交的 0.166.0 目录时逐项复现 0.166.0 表
  （`tests/bundle/test_record.py` 的 `KnownFrames`）。`configWarning`、`warning`、`remoteControl/status/changed` 在 schema 中，
  本次也已录到。

未观测（NOT_OBSERVED，不能据此认定“不提供”）：这些回合都没有触发压缩、独立 wait、取消或错误；Claude 没有
`stream_event`、`keep_alive`、`system/api_retry`，Pi 没有 `auto_retry_*`、`compaction_*`，Codex 没有
`contextCompaction` 与 `error` 通知。它们仍按 ADR-043 决定 2
由合成正反例与 schema/类型来源覆盖。

## S1-c：协议族表与公开流专项用例（套件定义，非已验证）

M4-T11 S1-c（ADR-043 决定 2、3）新增受审协议族表 `tests/fixtures/protocol/families.json`，以及各族的受审定义
`tests/fixtures/protocol/families/<族>/reviewed-keys.json`（App Server 另有 `schema-snapshot.json`）。族表、全部
`known-frames.json`、受审定义与嵌入的合成公开 fixture（`crates/hoh-agents/src/compat/fixtures/public/<族>.json`）都进入
`SUITE_SET_SHA256`。compat 套件在核心用例之后，按 transport 追加 `public_stream/<transport>/<族>/<用例>`。这些用例只单独
汇总（`compat::public::summarize`），不计入 `suite.status`、不改变 verdict、不写会话能力。S1-c 只计算并持久化组结果；
准入接线（S1-d）与形状语义（S1-e）未改，`public_stream.rs` 的版本判断也未改。以下均为自测，不是验收。

| 族 / transport | 参考版本 | S1-b 录制的处理 |
| --- | --- | --- |
| `claude-stream-json-v1` / stream-json | 2.1.317（历史）、2.1.318（录制参考）、2.1.333（加入） | 2.1.333 加入：公开投影读取的对象键集与 2.1.318 相同，只多 `result.written_at`（reviewed_ignored）；Read 的 `tool_result` 不带 `is_error`（`is_error` 为可选的 mapped：true→tool_error，false/缺失都不报错，也不声称成功）；分类表取 2.1.318 与 2.1.333 的并集（98 键） |
| `codex-app-server-v1` / app-server | 0.166.0（录制参考） | 0.171.0 **未加入**：其 schema 命中本族选择谓词，但封闭子图与快照不同（`agentMessage.moderation` 及其 display 定义、`contentTokenCount`、`environmentId`、CodexErrorInfo、UserInput），`schema_closed=NOT_RUN`，公开组 NOT_RUN。S2-b' 起含 `moderation` 的 schema 改选 `codex-app-server-v2`，0.171.0 在该族下仍 NOT_RUN（见 S2-b'） |
| `codex-exec-v1` / exec | 0.166.0（录制参考）、0.171.0（加入；S2-b3 修复轮 1 撤回，`withdrawn`） | 0.171.0 加入：键集相同，`exec_events.rs` 两 tag 字节相同；新 help 选项只影响启动。S2-b3 修复轮 1 撤回：exec 丢弃同一实现给出的最终回答展示决定（见本文 S2-b3 修复轮 1） |
| `pi-rpc-v1` / rpc | 1.5.0（历史）、1.6.0（录制参考）、1.6.1（加入） | 1.6.1 加入：消息与 agent 帧键集相同；`durationMs`、`result.structuredContent` 按 pi-agent-core `types.d.ts`（两版字节相同）判为 reviewed_ignored |

新成员的判定：`moderation`/`display` 不判为 mapped，也不判为 reviewed_ignored。display 的 show/hide/block 可能作用于已经
流出的 delta，离线无法核实发送端语义，所以按决定 4 保持 NOT_RUN，通道 unsupported；这是规则本身，不是遗漏。
`contentTokenCount`（schema 注明“completion telemetry”）、`environmentId`、`startedAtMs`/`completedAtMs`、Pi 的
`durationMs`/`structuredContent`、Claude 的 `result.written_at` 均为 reviewed_ignored。0.171.0 App Server 的这些成员
等 moderation 有可核实映射后，再随修订进快照。（S2-b' 按 CR-054 为 0.174.0 另建 `codex-app-server-v2` 决定了这些成员，见 S2-b'。）

每个公开用例都用生产规范化器处理族的合成参考帧，再把输出与手写预期逐字段比较，预期不由被测代码生成。各 transport 的
必需用例见 ADR-043 决定 2；`retry`、`compaction`、`delta`、`wait` 在未提供或未映射时，断言输出里没有对应活动，也不伪造。
没有唯一族时，只记录固定的 `public_stream/<transport>/_unselected/family_selection=NOT_RUN`，命中集合写在该用例的 detail
中。已知帧分类按族进行：唯一族用该族的登记表；0 个或多个族命中时，只用该 transport 各族共有的键。核心回放先核对
fixture 在族表中声明的族、transport、参考版本与 sha256，再回放。

**审查第 1 轮修复（T11S1C-100..104、200）：检查器对不认识的形状一律失败关闭。**

- `schema_closed`（`probe/closed.rs`）：`ServerNotification.json` 只索引一次，根 `oneOf` 的每个分支按 `method`、`ThreadItem.oneOf`
  的每个变体按 `type` 读取，每个分支计 1 步预算；判别字段必须是只含一个字符串的 `enum`。出现 `$ref`、`const`、多值或无标签的
  分支时，文件不可读，不选任何族（只记 `_unselected/family_selection=NOT_RUN`）；任一 method/type 有多个分支时（无论是否已映射），
  `schema_closed=NOT_RUN`。预算在索引中用尽时，所有族都不选，不会少选一个族。信封节点保留除 `$schema`（须为 draft-07）、
  `definitions`、`oneOf` 外的全部根关键字（如根 `allOf`、`$ref`），信封引用的定义也进入子图。schema 对象的关键字只有两类：
  遍历/比较集合 `properties`、`items`、`additionalProperties`、`anyOf`、`oneOf`、`allOf`、`$ref`、`type`、`enum`、`const`、
  `required`，以及受审 0.166.0 子图实际含有的约束和默认值 `default`、`format`、`minimum`、`minLength`（照原样比较，不删除）；
  注解集合 `description`、`title`（只在 schema 对象层删除）。其余关键字（`patternProperties`、`not`、`if`/`then`/`else`、
  `dependentSchemas`、`unevaluated*`、`prefixItems` 及未知关键字）和被遍历关键字的错误形式都使比较 NOT_RUN。
- `reviewed_keys`（`compat/public/keys.rs`）：表期望对象处出现的非对象值（动态 map 的值、对象数组的元素，任意深度）记为
  `Type` 发现；超过深度上限记为 `Depth` 发现；`$shared` 不能指向另一个 `$shared`（链与环在加载时拒绝）；判别字段不是字符串、
  或其值既不是受审变体、也不在该处的 `unprojected` 列表中，记为发现；帧键既不在 `frames` 中、也不在表的 `unprojected` 中，
  或帧没有键，记为 `Frame` 发现。`unprojected` 帧键等于该族已知帧登记并集减去投影的帧；以 `/*` 结尾的条目只覆盖带子类型的键。
  App Server 的 JSON-RPC 响应（无 `method`，有 `id` 且 `result`/`error` 恰有其一）由 `responses_unprojected` 明确登记为不投影。
  标签级 `unprojected` 取自族声明的录制与受审 schema：Claude assistant `thinking`（字段表：thinking 不公开）；App Server
  `ThreadItem` 的 12 个未映射变体、`UserInput` 非 text 变体、dynamic `contentItems` 的 `inputImage`/`inputAudio`；exec
  `item.completed` 的 `error` 项；Pi 的 `text_start`/`text_end`/`thinking_*`/`toolcall_*` 事件、`message_start` 的
  user/system/toolResult 角色、assistant 内容中的 `thinking`/`toolCall`。Pi `message_end` 的 system/toolResult 角色不是不投影：
  规范化器会读取任意角色的 `errorMessage`，所以作为变体登记（`role`、`errorMessage` 为 mapped，其余录制所见键为
  reviewed_ignored）。族声明的每条录制逐帧通过检查；其中登记为不投影的帧，单独送入生产规范化器时只得到未映射诊断。
- 无 `subtype` 的 Claude `result`：录制中的 result 都带 subtype，CLI 的已知帧登记只列五个 result 子类型，没有无子类型的
  result，所以它不按 `result/*` 的成员处理，而是记为未覆盖帧（`Frame{key: "result"}`）。公开 fixture 有对应的 reject 探针。
- App Server 的 `tool_start`/`tool_end` 增加 `mcpToolCall`、`dynamicToolCall`、`collabAgentToolCall`（合成帧按受审
  0.166.0 schema 写成，预期逐字段手写）：参数只公开 command/file_path/path；MCP 结果只取 text 项，dynamic 只取 inputText 项；
  collab 只记 handoff 边界，不公开 prompt 或 agentsStates。Claude `tool_end` 中 Read 结果的 `content` 改为字符串，与
  2.1.333 录制一致（仍无 `is_error`）。

## S1-e：未解释形状保持诊断或不完整（ADR-043 决定 4，自测，非验收）

自 M4-T11 S1-e 起，已授权通道的规范化器在投影每一帧之前，先用授权所属族的受审键集
（`tests/fixtures/protocol/families/<族>/reviewed-keys.json`）核对该帧；离线公开组调用同一个带守卫的规范化核心
（`compat::public::normalise`），两者不分叉。

- 键集外的键、已映射键的类型不符、未审变体、缺少受审 `required` 成员（投影读取的标识与正文，如工具调用 id、
  item id、delta 的 `itemId`/`delta`、文本块的 `text`、App Server userMessage 的 `content`、exec 已完成命令的
  `aggregated_output`、Pi 工具结束的 `result` 及其 `content`）或超出深度：该帧不投影任何内容；在 attempt 的每条原生流内按 `(activity, frame_kind)`
  聚合一条 `unreviewed_native_shape` 诊断，首条正文只列路径、键名与类型（未审变体只写判别键的位置，不写其标签值），
  不含字段值或原始帧；首行是族与 rev，其后每条发现单独一行、键名加引号（如 `assistant/"authorization": key outside the
  reviewed set`），不形成 `name:` 形式的凭据头，同一个去敏函数只替换键名本身形如凭据（如 `api_key`、`secret`、`password`）
  的那一行，其余键名照常列出（T11S1F-101）；该帧能指名的每个块各得一条 `public.gap`（原因同名，`first_offset` 为该块已发布的长度，
  `complete=false`），无法指名块时在接收位置记一条 gap；块的标识若不是安全判别值（超过 128 字节或含控制字符），也不用它
  指名，gap 同样记在接收位置（T11S1E-106）。流式文本块因此被“污染”（标识不安全时同样如此）：尚未发布的保留尾部与待合并
  文本直接丢弃，之后的增量与最终快照都不再发布，该块永不完整；此前已发布的前缀保留。
  同一流式块若已被先前被拒的帧污染，同一 frame_kind 的后一被拒帧不再另写一条 `unreviewed_native_shape` part，只计入该原生流内的 `(activity, frame_kind)` 聚合（流结束时汇总 count）（T11S1E-109），也不再加第二条
  `public.gap`（该键已污染时 taint 返回空；块已经不完整，已发布前缀保留）。非流式块仍是每一条被拒帧各一条
  gap。这只说明 gap 的条数，不改变污染本身，也不覆盖非流式块。Claude 的 `uuid` 与 assistant 文本块的 `message.id`
  按块键读取，但不是受审 `required` 成员（T11S1E-107）：`uuid` 不是字符串时块键回落到 `receive/{offset}`；assistant
  文本没有 `message.id` 时用 `message/{uuid}/{uuid}/text/{i}`。缺席本身不是缺少 required 的诊断，也不因此记 gap。
  被拒帧上已经出现、但不是安全判别值的 id 仍按 T11S1E-106 处理（不用它指名，gap 记在接收位置），那不是这条缺席回落。
  工具调用的 `id` 与 `tool_use_id` 仍是 required，不在这条回落里。
- 族登记表既不审查、也未登记为不投影的帧（例如没有 subtype 的 Claude `result`）在映射之前就被拦下，只得
  `private_or_unmapped_native_frame` 诊断，不再投影。登记为不投影的帧（如 Claude `keep_alive`、`stream_event`）以及映射
  没有产出任何部分的受审帧，经映射之后的兜底得到同一诊断（T11S1E-104）。
- Codex `agentMessage.moderation`/`display`：没有受审映射，`item/started` 即被诊断，所在消息在任何增量之前就不发布、
  不完整；0.171.0 仍因 `schema_closed=NOT_RUN` 不获公开授权（S1-c）。这是 `codex-app-server-v1` 的规则；S2-b' 起
  `codex-app-server-v2`（0.174.0）按 CR-054 扣留最终回答，`item/started` 仍只得诊断（见 S2-b'）。
- Pi `tool_execution_end.result.details` 登记为工具自定义的开放参数袋，只读取 `fullOutputError`（1.6.1
  `tools/bash.d.ts` 的 `BashToolDetails`）：出现时工具结束仍发布可见正文，但 `complete=false`，并在该工具块记
  `native_tool_output_unavailable` gap；不据此推断成功、失败或输出路径。`bashExecution` 消息没有受审变体，只得诊断。
- App Server `commandExecution` 完成时没有 `aggregatedOutput`（缺失或 null；受审快照中它可选、可空）：工具结束仍发布，
  但 `complete=false`，并在该工具块记 `native_tool_output_unavailable` gap，不用空串补成完整结果（T11S1E-100）。
- 读取器归约的超限帧（TEST-027-06）中，`codex-app-server-v2` 的 `commandExecution.aggregatedOutput`
  获准重读且通过规范化检查时，按 [M4-T05 C2b 工具输出重读](#m4-t05-c2b-工具输出重读) 发布，不另记 `native_frame_reduced`。
  其他已映射字符串被替换为截断对象时仍属类型不符，工具结束不发布、记 gap，保留进程层的 `native_frame_reduced`，
  不用空串或前缀补完整。Claude `keep_alive` 与 `stream_event` 只计入聚合诊断，不产生活动、用量或完成。缺用量时各项保持 null。
- 重复正文不同 id 各成一块；同一接收 offset 或同一原生身份的重放在守卫之前即被丢弃，不会重复诊断或 gap。

受审键集新增 `required` 成员，四族表与 `families.json` 的摘要随之更新。四族的 `mapping_revision` 由 1 升为 2
（T11S1E-110：各表新增 `required`、未审形状改为诊断与 gap，Pi 多读 `fullOutputError`）；它在 `families.json`（授权与
`schema_closed` 说明读它）、各族 `reviewed-keys.json`（`unreviewed_native_shape` 正文读它）、App Server 的
`schema-snapshot.json` 与各族公开 fixture 的预期正文中各有一份，运行时不互相比较，由
`test_027_01_t11s1e_110_every_copy_of_a_family_mapping_revision_agrees` 核对它们相等。各族 `malformed` 合成用例的预期
改为上述诊断与 gap。真实 runner/Persistence 链路：`product_public_streams` 的公开 fixture 在工具结束之后加一帧带未审键的
投影帧，经真实 runner、writer 与 Persistence 只留下该块的 `public.gap` 和 `unreviewed_native_shape` 诊断（T11S1E-103）；
其余同类回归（重开、DB_BUSY、epoch、迁移、`public_segments` 与其他决定 4 形状）归 S1-f，升级与运行中 Pending 归 S1-g，
live 归 S2。

## S1-f：经真实 runner、writer 与 Persistence 的回归（自测，非验收）

M4-T11 S1-f 把 S1-c..S1-e 只在规范化器/核心层证明的判据接到真实链路：fake CLI → 产品 runner → host 公开排水 →
writer → 项目数据库，断言只读持久化的行与公开对象，不注入 UI 事件（`crates/hoh-app/tests/product_public_streams/chain.rs`）。
帧除注明的录制外都是测试内构造的 synthetic；录制逐条回放，字节不改（fake 的 `hoh_hold`/`hoh_exit` 伪记录不发送）。

- 四种模式的最终回答所在投影帧带受审键集外的键（回合取自公开 fixture，先去掉 S1-e 在工具结束后追加的那一帧，使回答块是唯一
  被拒的块：T11S1F-100）；Claude 与 exec 的该帧信封上另带 M4-T09 故障夹具的 auth/env、系统提示词与
  thinking 字段（S1-e 偏离 4 移到不投影帧上的那组字段，这里回到投影帧）：落库为一条 `unreviewed_native_shape` 诊断与该回答块
  上一条 gap（Attempt 身份齐全，`first_offset` 等于该块已提交的字节数，`complete=false`），该块没有完整部分，字段值不进入任何
  公开事件或对象。诊断每条发现一行、键名加引号：四种模式都写出该键名，Claude 与 exec 还写出 `env`、`authorization`、
  `system_prompt`、`thinking`，各一次，均未被去敏（T11S1F-101；修复前这两种模式的发现含 `…/authorization: …`，整行被换成
  `[redacted]`，诊断一个键名也不列）。App Server 与 Pi 的回答先以增量流出：已提交的前缀在 Attempt 结束前即可读到，保留尾部在流结束时也不发布。
  同一回合的工具与用量照常落库，Attempt 正常结束。四种模式在存储重开后这些行都不变（T11S1F-102）；同一批帧经离线受守卫核心
  重放（Claude、exec，无合并；离线核心加一次直接的 writer 调用，不经 runner）由同一 writer 记录，不新增行。
- Claude `keep_alive` 只落聚合诊断（首条 count 1，结束汇总为累计数），不产生活动、用量、wait、工具或消息完成；其间运行的
  最后活动（ui 索引的 current 事实）停在压缩（t1），结果的用量（t2）才推进它；没有 `modelUsage` 时 `context_limit` 为 null。
- Pi 1.5.0 录制的 429 重试回合（`_provider-faults/pi/1.5.0/rpc-fault-429-retry-after`）：保持在最后一个 `auto_retry_end` 之后时
  Attempt 仍在运行，重试活动已提交且为 current，释放后 pi 以录制的 429 结束，Attempt 为 `FAILED`，失败原因是该错误的 provider
  类（`PERMANENT_EXTERNAL`，`adapter.turn_failed` 记同一类与错误正文），没有结束 gap（T11S1F-103）；在该处截断（`agent_settled` 之前 EOF）则 Attempt 失败，并落
  `native_stream_unfinished` gap。重试与 `agent_end` 都不算 settled。
  同一原生流包含多回合时，settled 按当前回合记录：Claude 的 `system/init` 或 `system/turn_starting`、exec 的 `turn.started`、App Server 的 `turn/started`、Pi 的 `agent_start` 清除上一回合的 settled；当前回合尚未结束就 EOF 时仍落恰一条 `native_stream_unfinished`。各模式的回合结束帧不变，公开流的 settled 只由它们置位：Claude 的 `result`、exec 的 `turn.completed`、App Server 的 `turn/completed`、Pi 的 `agent_settled`。Pi 的 Handled/State 属于 Attempt 判定（`pi::verdict`），不置位公开流的 settled（LOW10-R-105）。
- 旧补丁号列表之外的 claude 2.1.333 经自身验证后，其录制的读文件回合经真实链路落库；报告 0.171.0 的 codex（录制的 help 与
  App Server schema）照常运行，App Server 公开组 NOT_RUN（`schema_closed`），只落 `public_stream_unsupported` 诊断，正文含
  版本、transport 与用例名。

未经 runner 证明、留给后续切片：运行中 Rebind 后旧 epoch 不更新当前活动（S1-g；writer 层由 `delivery_public` 的测试证明）；
DB_BUSY 不计 inactivity 已由 M4-T09 的集成测试经 runner 证明，本切片未新增；live 归 S2。

## S1-g：升级时的公开流（ADR-043 决定 1、5，AC-027-04；自测，非验收）

M4-T11 S1-g 把升级流程中的公开流接到真实链路：fake codex（App Server 回放录制的
`tests/fixtures/protocol/codex/0.166.0/app-server-turn`，字节不改；`hoh_hold` 伪记录只是给 fake 的指令，不发送）→ 产品
runner → host 公开排水 → writer → 项目数据库，另以子进程运行 `hoh doctor --output json`。断言只读持久化的行、清单文件、fake 的
调用记录与 doctor 的 JSON（`crates/hoh-app/tests/product.rs`）。

- 扩展原有的升级测试 `test_027_04_a_new_codex_waits_for_the_suite_outside_the_write_lease`：A 自己的套件记录了 App Server
  公开组且全 PASS，写任务 T1 以已授权的通道启动；PATH 上换成 B 之后注册表即为 Pending，新 Attempt 被拒且没有任何公开事件；
  T1 在被拒之后才放行，仍把录制回答 `HOH_SAMPLE_OK` 作为完整消息发布，事件带 e1、`current=true`，没有
  `public_stream_unsupported`，且都在 B 的套件开始之前提交（运行中的 Attempt 保留启动时的授权）；T1 在替换之前已提交的公开行（被拒之前提交）在放行后仍在，kind、seq 与 payload 不变，带 e1、`current=true`（保留已提交块）。Pending 期间 doctor 的
  `public_stream` 项写明 B 的版本原文、App Server、B 的 hash 与核心判定 Pending，`remedy` 与 `compat.suite_deferred.detail`
  写明维护窗口；绑定保持 ACTIVE/e1，整个测试中没有任何 `team.binding_blocked` 或 `team.binding_fallback`（Pending 是等待）。
  B 的套件在写租约释放后运行，`compat.suite_completed` 记录 B 自己的 App Server 公开组且全 PASS；Rebind 到 e1+1 之后，
  B 的新 Attempt 在新会话中发布完整回答，事件带 e1+1；doctor 随后准入 `codex-app-server-v1`，`live` 为 null。T1 的公开事件
  都带 e1，且都在 `team.binding_applied{rebind}` 之前提交；T2 新 Attempt 的事件都带 e1+1，且都在其后提交。
- 新测试 `test_027_04_a_public_group_change_alone_keeps_the_session_and_its_epoch`：第一个 host 以产品套件登记 A，developer
  的会话 s1 在 e1 授予，reviewer 任务的回答完整发布（这个 fake 不结束续接线程的回合，所以 s1 的首个回合留给 T2）；host 停止后只把清单中 codex 的
  `public_stream/app-server/codex-app-server-v1/message` 由 PASS 改为 FAIL（**synthetic**：身份、各 hash、版本、套件摘要、
  核心用例与 status 都不变，仍符合 schema），再启动第二个 host：核心判定仍为 Verified，套件不重跑；T2 在 s1、e1 照常结束；
  绑定与 s1 的 `capabilities_json` 逐字节不变，developer 没有 Rebind、换绑、阻塞或新会话；T2 只有诊断，没有发布回答，
  `public_stream_unsupported` 的正文含核心判定 Verified、公开组 FAIL 与 `FAIL: message`；doctor 的 protocol 不变，App Server 项未准入
  并列出该用例。

“旧 epoch 不更新当前活动”经 runner 能证明的只有其前提：产品中 epoch 的每次变化（staffing 的 Rebind/Switch、团队配置的
检查点、SESSION_NOT_INDEPENDENT 的 rebind）都等该职位没有在途 Attempt，排水又在 Attempt 结束提交之前完成，所以一个 Attempt
不会在 binding 离开它的 epoch 之后写入公开事件。writer 自身的守卫由新的 writer 层测试
`persistence::public::tests::test_011_05_a_running_attempts_part_past_its_bindings_epoch_is_not_current` 证明：Attempt 仍在
运行、binding 被直接更新到下一个 epoch 之后，下一部分仍带 Attempt 自己的 epoch，`current=false`（原有的 `delivery_public`
测试世界没有 role binding，只覆盖了 Attempt 已结束的情形）。lead 已接受这一读法（选项 A：runner 侧证明前提，writer 层测试证明守卫），见 lead 决定记录 `.hoh-dev/m4t11/s1d-lead-decisions.md` 中 2026-12-04 的 S1-g 一条（Rulings: G7 option A accepted）。
Failed/Undecided 的选人按原策略处理，由 staffing 的单元测试证明，本切片未新增；它们的用户诊断按决定 5 修正：doctor 原先对所有未知协议都写“host 在没有写租约时自动运行兼容套件；运行中的写任务结束后即登记该版本”，现在只对 Pending 这样写，FAIL 或判不了的实现改为“同一实现不再自动运行兼容套件：换用其他版本，或升级 HoH 后由 host 在没有写租约时重新验证”（hoh-client doctor 的单元测试`only_a_pending_implementation_is_told_the_suite_runs_in_the_maintenance_window`；经 `hoh doctor` 子进程的 `test_027_04_doctor_tells_only_a_pending_codex_that_the_suite_runs_in_the_maintenance_window` 以产品登记的 codex 条目各改一处（**synthetic**）构造 Pending、Failed、Undecided，断言各自独有的句子；升级测试的 Pending 断言也改用 Pending 独有的句子）。live 归 S2。

## S2-b3：智能体快照 C' 上的录制与协议族准入（ADR-045；自测，非验收）

M4-T11 S2-b3 补齐 C' = `snap-20261205-ac36c23c147a`（claude 2.1.333、codex 0.174.0、pi 1.8.0、node v26.13.0；
`tools/agent_snapshot.py verify` 录制前后均为 OK）所固定版本的协议录制与协议族准入。方法与 S1-b、S1-c 相同，只换可执行文件。

**录制器的快照输入。** `record.py --cases … --agent-snapshot <C'>`（或 `HOH_AGENT_SNAPSHOT`）与 `record_faults.py --agent-snapshot`
用同一个 `Snapshot` 类（从 `record_faults.py` 移入 `record.py`，`record_faults.py` 引用同名对象，不分叉）：先 verify，非 OK 时
退出 69、不启动任何进程；claude、codex 为 `<C'>/bin/<agent>`，pi 为 `<C'>/node/bin/node <C'>/<implementation_relpath>`，经
S1-b 的同一 helper 与私有挂载命名空间运行，不调用 `pi_entry()`、不经任何用户 launcher；每个子进程的
`PATH=<C'>/bin:<C'>/node/bin:/usr/bin:/bin`；`--version` 须等于登记的版本行，版本目录取登记的 semver；发布前再 verify 一次，
快照变化则录制失败。认证处理不变：claude、codex 使用操作者的登录（HOME 不变），pi 的 settings 默认值与只读绑定的
`auth.json` 来自 Pi 默认位置的用户 agent dir `$HOME/.pi/agent`（即 S1-b 由托管 launcher 位置推出的同一目录，
`dist/config.js` 的 `getHomeAgentDir`），`~/.pi` 只读。`provenance.json` 合入快照身份（`agent_snapshot`：路径、id、
闭包、`snapshot.json` 的 sha256；launcher、实现与 node 的 relpath 和 hash，前后相等）。只有 `--cases` 可用快照输入。

**录制（live，产品回归输入，不是 live 验收）。** 一次 `record.py --agents codex,pi --cases app-server-read-file-success,exec-read-file-success,rpc-read-file-success
--agent-snapshot <C'>`（独占测试槽内，`PATH=/usr/bin:/bin` 启动，记录器把子进程的 PATH 换成 C' 的），三个回合都在第 1 次有效，
无重试（预算 3 回合、至多 2 次重试）；新目录 `codex/0.174.0`、`pi/1.8.0`，旧目录不变。`provenance.json` 的
`identity_before`/`identity_after` 与 help 前后 hash 相同，`agent_snapshot` 为 `snap-20261205-ac36c23c147a`、闭包
`ac36c23c147a396f…`、`snapshot.json` `a1cab32f99c5c6e9…`。

| 录制（`tests/fixtures/protocol/…/stdout.jsonl`） | SHA-256 |
| --- | --- |
| `codex/0.174.0/app-server-read-file-success` | `0dc8eedf36ee53ec842a70311eeab097db5e447ac9e48372a356edbe66e37995` |
| `codex/0.174.0/exec-read-file-success` | `c774a2784e38ab94bda1574419821509b9ae494089e967fa38403dc7a96d3c18` |
| `pi/1.8.0/rpc-read-file-success` | `119569de46ae1aebfcd8eb810bc285826e4238759b7a1b14a1e97df43cb3d70c` |

| transport / 版本 | 认证 | session / 实际模型 / 用量 |
| --- | --- | --- |
| Codex App Server 0.174.0 | `codex login status` 退出 0（`Logged in using ChatGPT`） | thread `01a247c1-8e6e-7ad0-b320-7b4412c92635`；thread/start 报 `gpt-6-astra`（provider `openai`）；末次 `thread/tokenUsage/updated` total input 33940（cached 28800）、output 92，`modelContextWindow` 258400；`error` 通知 0 |
| Codex exec 0.174.0 | 同上 | thread `01a247c1-bf3f-7402-8fdb-492000128c60`；exec JSON 不报模型；`turn.completed` usage input 36006（cached 17792）、output 88；顶层 `error` 帧 0 |
| Pi RPC 1.8.0 | `pi auth check --provider zai-coding-cn --json --no-refresh` 退出 0，`ready`/`api_key` | session `01a247c1-f5fe-7465-8ac9-5d619719e97a`；`zai-coding-cn` / `glm-5.4`，thinking `max`；两条 assistant 消息 input 1308/793、output 92/90（reasoning 62/61）、cost 0.00226928/0.00170588（`totalFromProvider` false），`auto_retry_*` 0；6 个 Pi 子进程的报告都是 uid 1000、无有效能力、`no_new_privs` 1、`auth.json` 与 `~/.pi` 只读，运行中的入口（`<C'>/node/bin/node`）在本 case 的 scope 内，环境不含 `PI_MANAGED_INSTALL_ROOT` |

**Claude 2.1.333 未重录。** C' 副本 `<C'>/bin/claude` 实测 sha256 `d8b4eb85b7df544a72d690779048ec5eff60c1475f00cdd4f73d0c473634967b`
（414,204,472 字节），与 S1-b 录制 `claude/2.1.333` 时的 `entry_sha256`（`identity_before`/`after` 相同）及 `snapshot.json`
登记值相同，即同一可执行文件；S1-b 的录制就是这个二进制的录制（比较记录在自测目录 `s2b3/claude-binary-comparison.json`）。

**录制器缺陷（已修）。** 本次录制后重建的 `compat-manifest.json` 把 S1-c 新增的 `families/` 当成一个名为 `families` 的
agent 列出四个“版本”；`write_manifest` 现只列出 claude、codex、pi 三个目录（红测在先），清单从磁盘重建后只新增
`codex/0.174.0`、`pi/1.8.0` 两项。

**准入（S1-c 的方法：逐成员判定，不按版本字符串）。**

| 族 / 版本 | 判定 | 依据 |
| --- | --- | --- |
| `codex-exec-v1` / 0.174.0 | 加入（`joined`），修复轮 1 撤回（`withdrawn`，见下） | `exec-read-file-success` 的帧种类、顺序与键路径和 0.171.0 完全相同（`thread.started`、`turn.started` 前两条配置弃用 `error` 项、agent_message、command_execution 开始/完成、`turn.completed` 与 usage），没有需要判定的新成员；`codex-rs/exec/src/exec_events.rs` 在 rust-v0.174.0 与 rust-v0.171.0 字节相同（`dafa872d…c5e0`，与 S1-c 钉住的相同），`event_processor_with_jsonl_output.rs` 只多一个 import 和一个被忽略的 `&[PathUri]` 参数（`cf0e909f…` → `8a79d940…`）；exec 登记表 8 种类型、来源标签与 0.171.0 相同；`exec --help` 选项不变（`codex --help` 多出云端启动选项 `--cloud`、`--env`） |
| `pi-rpc-v1` / 1.8.0 | 加入（`joined`） | `rpc-read-file-success` 的每个成员都已在受审表中：assistant 的 `thinking` 内容块（`thinking`、`thinkingSignature`）与 `thinking_*` 消息事件按“不投影”登记，assistant `message_end` 的 `durationMs`、`rawStopReason`、`thinkingLevel` 与 usage 的 `reasoning` 为 reviewed_ignored，system 消息的顶层成员与 1.6.1 相同；类型来源：pi-agent-core `dist/types.d.ts` 字节相同（`dbdda5a3…`），`docs/rpc.md`、`docs/json.md`、`docs/rpc-extension-ui.md` 与 1.6.1 字节相同（npm 包比对），`dist/core/agent-session.d.ts`（`9aac1437…` → `20a47452…`）只增加树导航与私有提示辅助函数，pi-ai `dist/types.d.ts`（`e1cdc7dd…` → `c4563613…`）增加图像 API 名称与请求选项（不是流成员）和可选的 `Usage.imageOutput`；known-frames 与 1.6.1 相同（26 键，来源标签相同）；`--help` 只多 `--agent-dir`（配置目录的启动选项，HoH 通过 `PI_CODING_AGENT_DIR` 设置） |
| `pi-rpc-v1` 新成员 `Usage.imageOutput` | reviewed_ignored | 类型来源注明是图像输出 token、`output` 的子集（与 `reasoning` 同类）；公开用量只映射 input/output/totalTokens/cost；登记在 assistant `message_end` 的 `usage`，本录制中未出现；测试钉住带该成员的 usage 无发现 |
| `codex-app-server-v1` / 0.174.0 | **不加入**，`schema_closed=NOT_RUN`，App Server 公开组 NOT_RUN（S2-b' 处理）；S2-b' 起由新族 `codex-app-server-v2` 接纳 | 见下与 S2-b' |

族表（`families.json`）为两个版本各加一条 `joined` 参考版本（provenance、known-frames、录制的路径与 sha256、上表依据）并登记
其 known-frames；`codex-exec-v1` 与 `pi-rpc-v1` 的 `reviewed-keys.json` 只更新来源说明，pi 表多一个 reviewed_ignored 成员
`imageOutput`；映射修订保持 2（投影不变）。两个新 known-frames 进入 `compat/definition.rs`，套件摘要随文件变化
（`SUITE_SET_SHA256` 由嵌入文件计算，无手写摘要）。新测试：两份录制逐帧通过受审表，每个投影帧加一个未受审成员都成为
`Unreviewed` 发现（反例仍为红）；族表测试断言两个新 `joined` 版本，App Server 仍只有 0.166.0。（修复轮 1 起 exec 0.174.0 与
0.171.0 的角色改为 `withdrawn`，见下。）

**Codex App Server 0.174.0：`schema_closed` NOT_RUN（自测记录，`compat::suite` 用录制的 help 与 schema 导出跑整套）。**
导出命中 `codex-app-server-v1` 的选择谓词，但封闭子图与受审快照不同：未受审定义 `AgentMessageDisplay`、`AgentMessageModeration`、
`AnswerAnnotation`、`AnswerReplacement`、`BlockReason`、`HelplineSubject`、`PromptWellbeingResult`、`TrustedContacts`；变化
`CodexErrorInfo`（关键字变化）、`ItemCompletedNotification`（新成员 `contentTokenCount`）、`UserInput`（关键字变化）、
`item/agentMessage`（新成员 `moderation`）、`item/mcpToolCall`（新成员 `environmentId`）；无缺失。App Server 公开组只有
`schema_closed` 为 NOT_RUN，核心用例自行决定 suite 状态；同一实现的 exec 公开组当时 PASS，修复轮 1 起因
`display_decision_absent` FAIL 而不 PASS（见下）。相对 0.171.0 的导出：新增定义
`PromptWellbeingResult`（`AgentMessageModeration` 新成员 `promptWellbeingResults` 引用）与 `ThreadRealtimeSessionInputReason`，
`CodexErrorInfo` 的枚举新增 `apiKeySpendLimitExceeded`、`projectSpendLimitExceeded`、`organizationSpendLimitExceeded`；
schema 导出 332 个文件（0.171.0 为 331，多 `v2/StartupGatewayOAuthChangedNotification.json`），树 hash
`7a0f63ac60db83c7ebf1f8c5a6c6cff118a2cef2746a247ca2658fa54d1d405f`；ServerNotification 方法 87 个、服务端请求 10 个，与 0.171.0 相同。
本次正常回合两条 agentMessage 的 `moderation` 都是 `null`（`phase` 为 `commentary`、`final_answer`）；录制相对 0.171.0 多出
`mcpServer/startupStatus/updated` 的 `durationMs` 与 thread 的 `daybreakProgramPropagationEnrolled`。这些成员的映射由 S2-b' 决定。

### S2-b3 修复轮 1（自测，非验收）

**codex exec 撤回（lead 的 exec 核对，`.hoh-dev/m4t11/s2bp-lead-exec-check/`）。** rust-v0.174.0 的
`codex-rs/exec/src/event_processor_with_jsonl_output.rs`（sha256 `8a79d940…2f82`）把 `ThreadItemPayload::AgentMessage { text, .. }`
映射为只含正文的 exec 项：同一实现给出的最终回答展示决定（show、带替换的 hide、带原因的 block）在 exec 中丢失，隐藏或拦截的回答
正文仍会被发布，与 ADR-043 决定 4（展示约束未知时不发布完整正文）冲突。因此 `codex-exec-v1` 不再接纳 0.171.0 与 0.174.0：

- 族表为 `codex-exec-v1` 增加必需用例 `display_decision_absent` 与规则 `display_decision`（读 `ServerNotification.json` 中
  `ThreadItem` 的 `agentMessage` 变体；`reviewed_members` 为 0.166.0 的成员 delivery、id、memoryCitation、phase、questions、
  text、type，`decision_members` 为 `moderation`；依据即上述源码与 hash）。用例由同一实现的 App Server schema 判定，不比较版本
  字符串：只有受审成员 → PASS；含 `moderation` → FAIL（exec 丢弃该决定）；有其他未受审成员、找不到唯一 `agentMessage` 变体或没有
  schema → NOT_RUN。受审成员子图里或唯一的 `item/completed` 上嵌着判定成员则 FAIL；子图读不了、`item/completed` 有多个分支、预算耗尽，或引用链的发现深度超过 REF_DEPTH（64；这是深度优先走到的深度，不是最短链）则 NOT_RUN。嵌套的判定成员和读不了的部分同时存在时，行走顺序里先遇到的那个决定 FAIL 还是 NOT_RUN。行走顺序：变体的受审成员（按映射顺序），再是 `ThreadItem` 基对象的成员（每个变体都有，S2BP-R-400），最后是唯一的 `item/completed` 分支；基对象成员的子图与受审成员的一样走读。被走读的 schema 在 `required` 里列出判定成员也算遇到（LOW16-R-103）。受审成员或基对象成员的子图引用 `ThreadItem` 时即含每个变体的成员，不再走读，NOT_RUN（LOW16-R-102）；`item/completed` 分支自身对 `ThreadItem` 的引用就是索引所读的那一项，不再进入。不走读被比较的值（默认值、枚举等）。变体只按封闭的对象 schema
  读取（S2B3-R-350，修复轮 2）：`type` 恰为 `"object"`、`properties` 是映射、`required`（若有）只列其中的名字，此外只允许值既非
  schema 也非实例的注解（`title`、`description`、`$comment`、`readOnly`、`writeOnly`）；任何其他关键字（`allOf`、`anyOf`、
  `oneOf`、`$ref`、`additionalProperties`、`patternProperties`、`not`、`if`/`then`/`else`、`dependencies`、`default`、
  `examples` 或未知关键字）都可能增加或放开规则读不到的成员，用例为 NOT_RUN，绝不 PASS。
- 0.171.0、0.174.0 的参考版本角色由 `joined` 改为 `withdrawn`（录制与键审查保留，帧分类不变）；来源清单的 family_candidate
  同步。按录制的 help 与 schema 导出跑整套：两版的 exec 公开组只有 `display_decision_absent` FAIL，补充核心组 PASS，exec 公开
  通道 unsupported，诊断原因写明“exec 丢弃最终回答展示决定”；0.166.0 的 exec 仍被接纳。
- exec 作为条目自身 transport（无 App Server，故无 schema）时，`display_decision_absent` 为 NOT_RUN，exec 公开通道
  unsupported（原因：未证明不存在会被丢弃的展示决定）。这是 ADR-043 决定 4 的保守取向，核心 suite 状态不变；当前 codex 版本
  都有可用的 App Server，此情形只在其不可用时出现。
- 族表、嵌入定义随之变化，`SUITE_SET_SHA256` 由嵌入文件重新计算；映射修订保持 2（不新增投影）。

**只增加 reviewed_ignored 成员时映射修订不变（S2B3-R-200）。** 只把成员登记为 reviewed_ignored（不投影）的变更保持
`mapping_revision`，但嵌入文件变化使套件摘要变化、旧清单失效。`pi-rpc-v1` 的公开 fixture 增加带 `Usage.imageOutput` 的
assistant `message_end` accept 探针，表若丢掉该成员，套件的 `reviewed_keys` 用例即不 PASS。

**逐版本 known-frames 覆盖（S2B3-R-201）。** 族按各版本 known-frames 的并集分类；新测试要求每个带自有 known-frames 的参考版本
覆盖其自身录制的全部帧键（按族的 sections 读取嵌入文件），从单一版本文件删掉一个键（并集仍有）也会被发现。

**录制器的使用锁（S2B2-FIX1-2）。** `record.py --cases --agent-snapshot` 与 `record_faults.py --agent-snapshot`（外层与命名空间内
的内层）在快照模式下从第一次 verify 之前到最后一次 verify 之后持有 `<root>/.locks/<id>.lock` 的 LOCK_SH（复用
`agent_snapshot.py` 的 `_use_lock`：根为快照父目录的 realpath，且已验证快照须是其子目录）；期间并发 `delete` 被拒绝，delete
持有锁时录制立即拒绝（退出 69，未启动任何进程）。

**Pi 命名空间只读绑定 C'（S2B3-R-101）。** 快照模式下 `record.py` 的 Pi 命名空间除 `auth.json` 与 `~/.pi` 外，还把 `<C'>`
自身绑定为只读，每个子进程的报告列出其挂载；S1-b 的认证处理不变。S2-b2 的故障录制已在 C' 只读绑定下运行过 Pi 1.8.0。本轮
没有新录制，已提交录制的报告仍只含两个挂载。

**live 录制与快照的绑定（S2B3-R-100）。** S2-b2 的绑定检查扩展到 `codex/0.174.0`、`pi/1.8.0`：与故障重录和探针 fixture 同一个
`agent_snapshot` 块与 node，各 agent 的 relpath 与 hash 处处一致（本机有登记时与 `snapshot.json` 比较），`identity_before` 等于
`identity_after` 与顶层身份，help hash 等于已提交 help 文件，codex 各 case 由快照 launcher 运行，Pi 的 6 个隔离报告按
`pi_isolation_problems` 判定且顺序与探针一致。审查者的变异 M2、M4、M6 及其邻近变异都使检查变红。

## S2-b'：Codex App Server 0.174.0 的最终回答扣留（CR-054，方案 A；自测，非验收）

M4-T11 S2-b' 按 CR-054（owner 方案 A）接纳 C' 的 codex App Server 0.174.0。rust-v0.174.0 的展示判定
（`AgentMessageModeration.display`）只出现在最终回答的 `item/completed` 上，增量与 `item/started` 不受其约束，
`turn/moderationMetadata` 为实验接口（未启用 experimentalApi，不会收到）。因此最终回答在其 `item/completed` 之前一律扣留，
完成时按该帧的判定整段发布或替换。以下为自测记录，不是验收。

**新族而非修订（ADR-043 决定 3）。** 新增 `codex-app-server-v2`（映射修订 1，参考版本 0.174.0，角色 `recorded-reference`），
不修订 `codex-app-server-v1`：一个族只有一份受审快照，若把 v1 的快照换成 0.174.0 的，0.166.0 的 `schema_closed` 即成
NOT_RUN（违背“0.166.0 行为不变”）；且 agentMessage 的发布语义不同（v1 逐增量流式，v2 扣留后整段发布），属于“字段语义无法
共享时另建族”。选择谓词互补：v1 要求 `ThreadItem` 的 `agentMessage` 变体都不在 `properties` 中列出 `moderation`
（`thread_item_members_absent`），v2 要求某个变体列出它（`thread_item_members`），一份 schema 只满足其一。两个谓词只从
封闭对象变体读成员（修复轮 1 DC-S2BP-CLOSED：`closed_object()`，类型恰为 "object"、`properties` 为映射、`required` 只列
其属性、除注解外别无关键字；`allOf`、`$ref`、`additionalProperties` 等任何可能增减成员的关键字都使该变体不可读），该类型
任一变体不是封闭对象时两个谓词都不满足：不选任何族（公开组只有 `_unselected/family_selection` NOT_RUN），exec 的
`display_decision_absent` 也判不了（Unknown，原因写明关键字）。读取变体成员的位置共四处，都经同一读取器：选择谓词的
`thread_item_members` 与 `thread_item_members_absent`（`probe/closed.rs` 的 `Index::members_of`）、exec 的
`display_decision`、封闭比较对变化节点的成员描述；族表加载时的划分校验只读族表数据，其互补性依赖上述同一读取器。
`ThreadItem` 节点自身（`oneOf` 之外的基对象）的成员与组合关键字也是每个变体的（修复轮 2，S2BP-R-400，审查 B2 的探针
P3）：`Index::of` 先经同一 `closed_object()` 读取基对象（只有注解时没有成员），且其成员只能是受审的共享集合
`completedAtMs`、`startedAtMs`（0.166.0、0.171.0、0.174.0 三份导出的基对象恰为这两个成员）。基对象不封闭（`allOf`、`$ref`、
`additionalProperties`、`patternProperties` 等）或多出成员（如 `properties.moderation`）时该文件不被索引：不选任何族，
`display_decision` 与 exec 的 `display_decision_absent` 都判不了（Unknown，原因写明关键字或成员）。
`tagged()` 只读判别字段 `properties.type.enum`（`imageGeneration` 等变体本身用 anyOf，不能要求全部封闭），不读成员。变体的
其他内容（如未受审关键字）由选中族的封闭比较判定（不符即 `schema_closed=NOT_RUN`）；族表加载时校验：有
`final_answer_hold` 的族必须声明该成员存在，同 transport 的其他族必须声明其不存在，任何 schema 都不会同时命中两族。
内建 App Server 登记表（选择之前的分类）仍是两族登记表的交集，即 0.166.0 的登记表（0.174.0 只多两个键）。

**扣留的实现（CR-054 第 3 节）。**

- 状态只在规范化器内：`held` 按 item id 记一个定长枚举（`Streamed`、`Held(相位标签)`、`Done`，修复轮 2 加上其他类型的
  未完成 item `Other` 与终态 `Completed`），不存任何增量正文；
  被扣留的增量只计入聚合诊断 `final_answer_held`（在 attempt 的每条原生流内按 `(activity, frame_kind)` 聚合，首次一条带说明，流结束时一条带计数），不进合并缓冲，也不进入队列。
  没有新增缓冲，没有新增或放宽任何上限；队列、分段预算不变；不启用 experimentalApi。
- 分类看消息的第一帧（3.1）：`commentary`、`partial_answer` 照旧流式；`final_answer`、缺失、null 与枚举外的相位都扣留；
  第一帧就是增量（没有 `item/started`）的消息相位未知，同样扣留（标签 `unstarted`）。被扣留消息的第一帧产出其块的登记
  （见下文 3.6），因此该 `item/started` 不再得到 `private_or_unmapped_native_frame` 诊断；流式消息的 `item/started`
  仍只得该诊断（与 v1 相同）。
  登记的 `<起始相位>` 是 `hold::class_of` 给第一帧的标签，封闭集合：`final_answer`、`phase_missing`（无 `phase` 键）、`phase_null`（`phase: null`）、`phase_unknown`（枚举外的值）、`unstarted`（第一帧是增量）。
- 发布走既有路径（3.4）：完成帧之前的待合并文本先按原样冲出，然后在完成帧的接收位置产出一条消息部件（块
  `message/<id>`，即登记的同一块，`first_offset` 0，`complete=true`），与其他部件一样经同一队列、同一分段规则（超过 16 KiB 的正文外置为段）
  写入。判定表：moderation 缺失或 null、`moderated=false` 且无 display、`show`（有无 annotation）→ 正文整段；`hide` → 只发布
  “回答已被替换”通知，写明替换类别 `wellbeingPromptHelpline`（`name` 为类别，活动 `final_answer_replaced`）；`block` → “回答已
  被拦截”通知，写明原因类别 `protection`/`cyber`，不含 `protectionType`、`trustedAccess`（活动 `final_answer_blocked`）；
  `moderated=true` 而无 display、未知 mode/version/变体、成员或类型不符、不可解析 → 无类别的拦截通知加诊断
  `final_answer_display_unrecognised`（写明族、修订、消息 id 与路径/类型原因，不写任何值）。通知永不为空。
  该诊断的身份为 `diagnostic/final_answer_display_unrecognised/<id>`（块同名），位于完成帧的接收位置，`<id>` 为该帧的 item id（不是安全判别值时为字面量 `(id not shown)`），完整、带正文，只与同一消息的无类别 `final_answer_blocked` 通知同在，每条消息至多一条。
- 判定由严格读取器读取：受审表把 `moderation` 登记为决定成员（`decisions`），守卫不检查其内部，交给读取器按 0.174.0 schema
  逐成员判定；这样未知判定得到 3.4 要求的拦截通知与诊断，而不是守卫的缺口。其余成员仍由守卫检查（如完成帧多出未受审键，
  守卫拒绝，该块除登记外只有守卫的一个缺口，结束时不再补）。
- 完成永不到来（3.6）：被扣留消息的块在其第一帧（通常是 `item/started`，没有时为第一个增量）就登记：在该帧的接收位置写
  一条诊断 `final_answer_withheld`（`native_item_id` 为 `withheld/<接收位置>/<起始相位>/message/<id>`），无正文、不完整、
  不是缺口，与其他部件一样经队列落库。之后若回合结束（`turn/completed`）或流结束（EOF、进程被杀，均走读取器的 `flush`）
  而完成帧未到，规范化器不再接受该消息的任何内容（迟到的完成帧与增量都不发布）；attempt 结束时（任何终态或
  UNKNOWN_EFFECT，在结束本身的事务里，`interrupted` 缺口之前）存储层对每个已登记、块上既无完整部件也无缺口的块写该块
  自己的缺口 `final_answer_withheld`（hoh-core `public::withheld`；身份取自登记：原生 id、接收位置、流；`current=false`；以
  `<登记 id>/gap` 作为原生部件，重复执行不重复写）。于是整段发布（或以通知发布）的块读作完整、没有缺口（之后若有帧复用其 id，
  按下文 DC-S2BP-REUSE 记一个 `final_answer_item_id_reused` 缺口，修复轮 2），从未完成的块
  恰有一个缺口、永不完整（修复轮 1，审查 A (f)：原先登记本身就是缺口，整段发布的块也带缺口，时间线、TUI、读模型都把它读成
  不完整）。**登记时机：在第一帧登记，缺口在结束时由存储层补。** 取消时宿主中止该 attempt 的 runner
  （`crates/hoh-app/src/host/control.rs` 的 `cancel` 对在途任务 `task.abort()` 并等待其结束，然后才写取消事务），读取器的
  `flush` 与其后的部件不会再落库；登记若仍在公开写入队列中（例如存储忙、drain 在重试 DB_BUSY，审查 A (c)），drain 被丢弃
  时把未落库的事实交给存储（`Loss::unsettled_facts` → `Store::keep_unwritten_public`；FLAKE-25 从登记扩展到上述无正文
  事实和生成的通知，按 attempt 保存，上限仍为 4096 条，超出时按存入顺序丢最旧的，修复轮 2 S2BP-R-304），取消事务先写
  这些事实、再为仍未完成的登记写缺口，该事务提交后其读取的事实
  才从保存处移除（回滚则留给下一次结束）；executor 丢失回合（`executor_lost`）时 runner 也先结束 drain、交出登记，再写结束事务
  （S2BP-R-303）；写入线程稍后若仍处理到同一登记，按原生部件去重，不重复。登记用诊断
  而不是空消息：空消息部件会被读成“空回答”，CR 禁止以空块充当替换。判定到达时（show/hide/block/无法识别）在同一块上
  追加完成的部件。状态仍为每条消息一个定长枚举。
- item id 复用（DC-S2BP-REUSE，修复轮 1 审查 A (e)，修复轮 2 S2BP-R-300 审查 A3）：在扣留族下，一个 id 的状态是它的帧能
  发布什么的唯一依据，（方法，item id）去重不再参与决定（`hold::reuse`，规范化器的 `feed_frame` 在映射之前调用）。该 id
  自己的 `item/completed` 一经处理（发布、按判定替换、被守卫拒绝或未映射），无论原先是流式、扣留、已扣留到底还是其他类型，
  状态都成为终态 `Completed`；之后任何带该 id 的帧（item/started、增量、item/completed，agentMessage 或任何其他类型）都不发布，
  逐帧计入诊断 `final_answer_item_id_reused`（在 attempt 的每条原生流内按 `(activity, frame_kind)` 聚合，流结束时给出计数），并在它会写的块上记同名缺口（每块一次；id 不是
  安全判别值时缺口记在接收位置）。唯一的例外是重复帧（DC-S2BP-REUSE-DUP，CR-054 3.8 重复处理不变）：与已处理过的
  `item/started` 或 `item/completed` 完全相同（方法与 params，`hold::Processed` 按帧记 SHA-256 摘要，定长）的帧照旧丢弃，
  不发布、不诊断、不记缺口，最终文本不变；增量从不算重复，params 有任何成员不同的 item 帧仍是复用。另外三种也是复用：agentMessage 的帧落在作为其他类型打开的 id 上；其他类型的帧落在
  agentMessage 的 id 上（流式、扣留中或已扣留到底）；流式消息尚未完成时，同一 id 又以扣留相位的 `item/started` 开始
  （其后的增量可能是最终回答的；该 id 从此为终态）。被扣留的 id 被其他类型复用时仍保持扣留，直到它自己的
  `item/completed` 按判定发布。未完成 item 的重复 `item/started` 不发布也不诊断。按 id 记状态的位置逐一核对：规范化器的
  `native_seen`（扣留族下不再查询，其他族与 exec、Claude、Pi 照旧去重）、`held`（即上述状态）、`streams`、`tainted` 与
  `pending_text`（按块，块由 id 命名，复用时经 `taint_for` 清除尾部与待合并文本并记缺口）、`unmapped`（在每条原生流内按 `(activity, frame_kind)` 聚合诊断，
  不决定发布）、`pi_message`（只用于 Pi）；存储层按（attempt，原生流，原生部件 id，部件序号）去重（复用帧不产生部件，
  不受影响）；驱动的 `seen_items`（只认 userMessage，用于输入回执）。最终文本不再自己按 id 记状态（修复轮 3），
  取公开流对该 item 的结论（下两条，DC-S2BP-ONE-VERDICT）。
- 回合的最终文本（`final_text`，修复轮 1，审查 A (b)）：它是 `input.applied.answer`、监督决定行与验证报告的来源
  （`persistence/inputs.rs` 的 `finish`、`host/product.rs` 的 Observed 与监督决定行、`host/completion.rs` 的验证报告与规格
  审查报告），取最后一个在回合结束前完成的 agentMessage：判定允许整段发布时为其正文，否则为 HoH 代替它发布的通知
  （hide/block/无法识别），绝不含正文的任何部分；回合结束后才完成的 agentMessage 不是最终文本（3.6 不发布它）。修复轮 2
  （S2BP-R-301）让最终文本跟随公开流的结论，但驱动自己复算受审键守卫与 id 状态，与公开流有分歧（审查 A4 的探针 d1–d5、
  审查 B3 的 3A/3B：重复帧、`item/started` 或增量上的未受审成员、其他回合的帧、信封成员、未开始即复用等）。
- 一个结论（DC-S2BP-ONE-VERDICT，修复轮 3，S2BP-R-501、R-500/R-552，取代修复轮 2 驱动的复算）：一个 agentMessage
  完成帧的正文能否成为最终文本只判定一次，就是公开流规范化器对该 item 的结论（`hold::Verdict`），驱动不再复算。结论涵盖
  扣留类与展示判定、受审键守卫对该 item 每一帧的检查（任何一帧被拒绝，块即被污染：其上已有缺口）、id 复用、重复帧，以及
  规范化器处理到的其他回合的帧。三种结论：
  - `Decided`：公开流按展示判定发布了该块（流式消息为其已发布的正文加完成，扣留消息为整段或通知）。最终文本为
    `reply_of`：判定允许整段发布时为正文，否则为对应的通知。
  - `Withheld(原因)`：公开流没有按判定发布它。最终文本为无法识别判定的通知（CR-054 3.4：未知即按 block 处理），每个 item
    记一条 `adapter.diagnostic`（`reason` 为 `final_text_withheld`，`why` 为公开流该块的缺口原因，如
    `unreviewed_native_shape`、`final_answer_item_id_reused`、`final_answer_withheld`、`native_frame_not_mapped`，
    读取器的 `invalid_native_frame`、`native_frame_incomplete_or_skipped`、`native_frame_reduced`），绝不取该 item 的
    正文。修复轮 2 的 `why` 值 `item_id_reused` 由公开流的 `final_answer_item_id_reused` 取代。
  - `Repeated`：重复帧（DC-S2BP-REUSE-DUP 及非扣留族的（方法，id）去重）。最终文本不变，不再诊断。

  机制（方案 A）：stdout 读取器（`process::read_stdout`）对每一帧运行规范化器，把规范化器对这一帧的结论与帧放在同一条通道
  消息里交给驱动（`process::Judged`，驱动经 `Process::next_judged` 读取），配对是结构性的。可解析的帧中只有 agentMessage
  的 `item/completed` 带结论；规范化器在其模式为 App Server、未被判为 unsupported 且受审键可读时才给结论（`judges`）。通道投递
  不计入结论：公开队列背压丢弃、队列关闭或登记丢失都不改变结论；队列关闭后，`judges()` 为真的规范化器仍逐帧判定
  （只为结论，其部件不再发布）。其他模式不再解析或规范化公开部件；所有模式照常交付原生帧、递增接收位置，计入
  `frames_after_close`（S2BP-R-654）。不完整或不可解析的帧在读取器中记缺口，其结论为
  `Withheld`（原因即该缺口）。被缩减的帧（没有产生重读任务时）记缺口 `native_frame_reduced`，结论只在本应为 `Decided`
  时改为 `Withheld(native_frame_reduced)`，其余不变，不是完成帧的缩减帧没有结论（S2BP-R-602）。完成帧到达驱动的路径与各自取得结论的方式：
  1. 运行中的回合：读取器 → `Judged` → `drive` → `on_line` → `on_notification` → `on_turn_notification` → `final_text`，结论随帧。
  2. 回合 id 确认之前到达的本线程帧：连同结论暂存于 `early`，回合 id 确认后经路径 1 的 `on_notification` 处理。
  3. 回放（`replay_facts`，以及判定录制的 `drove`）：不经过进程。以读取器所用的同一构造函数（`Normalizer::admitted_coalescing`）
     建立规范化器，经同一 `process::normalise` 逐行喂入，结论随行交给驱动（`Judge`）；所产部件丢弃。

  获准通道判定时，一个完成帧若没有带结论到达驱动（目前没有已知路径），按 `Withheld` 处理（`why` 为 `no_public_verdict`），
  不由驱动判定。没有获准通道的回合（直连模式、单元测试中的伪进程）没有结论，仍只看展示判定。驱动中删去的部分：
  `withheld_by_stream`（受审键守卫的复算、按 id 的 `hold::reuse` 状态 `ids` 与重复摘要 `processed`、增量分支）与
  `channel_of`。

  等价测试：逐一取录制的 codex App Server 回合（0.166.0 的 `app-server-turn`、`app-server-resume`、`app-server-steer`、
  `app-server-interrupt`；0.171.0 与 0.174.0 的 `app-server-read-file-success`）、三段摘录（`app-ro-new`、`app-ro-resumed`、
  `app-control`，原样与 moderation 置 null）和上述探针形状：读取器逐帧的结论与两种合并模式下规范化器的结论相同；以读取器
  结论驱动与以回放 `Judge` 驱动，最终文本与诊断相同；在这些序列上，最终文本恰在公开流整段发布该块（有完整的消息部件、
  无缺口）时为正文，否则为通知。这不是一般性质（S2BP-R-602）：块整段发布之后，复用其 id 的迟到增量给块记
  `final_answer_item_id_reused` 缺口，最终文本仍为正文（审查 A5 的探针 p9）；快照与增量不一致时见下面的余项（p5）。已知余项：流式消息的完成快照与已收到的增量不一致时，公开流不补发（块为已发布的增量加完成），结论
  仍为 `Decided`，最终文本取快照；规范化器不按线程与回合过滤（审查 A4 的既有积压）。

  最终包（第 4 轮即上限轮之后；S2BP-R-600、R-650、R-651、R-652；自测，非验收）：等价测试的序列加入审查 A5 的探针形状
  p1（本回合的帧全部先于 turn/start 的响应到达，经 `early`）、p2（v2 流式 commentary 的一条增量被守卫拒绝，块被污染）、
  p3（v1 在已完成的 id 下另一正文的完成帧，即（方法，id）去重的重复帧）、p4（另一回合的 turn/completed 先于最终回答的完成帧，
  被扣留的回答在该处被扣下）与 p10（v1 流式回答的一条增量被守卫拒绝）；每个形状另有具名测试，以读取器的结论驱动与以回放
  `Judge` 驱动，最终文本与诊断相同且符合公开流。另有：获准通道上暂存于 `early` 的完成帧（审查 B3 的 3A/3B，消息帧全部先于
  响应到达）保留各自的结论（R-650）；v1 中完全相同的完成帧重放，结论为 `Repeated`，最终文本不变、不诊断（R-651）；
  `process::normalise` 对被缩减的、本应 `Decided` 的完成帧给 `Withheld(native_frame_reduced)` 并记缺口，对不是完成帧的缩减帧
  不给结论，对被截断的帧（Partial）给 `Withheld(native_frame_incomplete_or_skipped)` 且不含其正文（R-652）。每条由审查给出的
  对应变异证红（A5M6–A5M9、A5M13、b4m8、b4m10、b4m11）。测试辅助 `process::read_stdout_for_test` 把读取器、字节写入、
  事件收集与公开队列的排空作为调用任务内的 future 一起驱动（`tokio::join!`），不另起任务（S2BP-LEAD-01：`host::begun` 的
  spawn 扫描只略过测试模块，这个 `#[cfg(test)]` 函数在测试模块之外，按生产源码扫描）。
- 客户端可读事件不带原始帧字节（修复轮 1，审查 A (a)）：`adapter.diagnostic` 的 `head`、`frame` 与 `adapter.unknown_event`
  的 `frame` 只留在存储的事件与 attempt 的原始审计（raw 日志、diagnostics.jsonl）中，发给客户端的协议事件（SSE，TUI 经由
  它读取）去掉这些字段并以 `raw_audit_only` 列出；长度、前缀/整帧摘要、原因、方法名保留（AC-027-02/03 要求的是诊断保存
  这些内容，并可从 raw 旁路取回原始帧，不要求客户端事件携带）。getRun、输入列表与时间线本来不带这些字段。
- 已流式的消息在完成时被限制（3.7/第 6 节）：已发布的前缀保留，未发布的尾部与待合并文本丢弃，块永不完整，记缺口
  `streamed_answer_display_restricted` 与同名聚合诊断（在 attempt 的每条原生流内按 `(activity, frame_kind)` 聚合，流结束时给出计数）。
- 其余（3.8）：commentary、partial_answer、工具开始/结束、用量、错误与 v1 相同。
- 超过 1 MiB 的 `item/completed` 帧（REQ-027 行为 7）在规范化之前由帧读取器拒绝：attempt `FAILED/PROTOCOL_FRAME_TOO_LARGE`，
  被扣留的正文从未发布，该块只有登记与 attempt 结束时写的扣留缺口。
- exec：同一实现的 exec 公开通道仍因 `display_decision_absent` FAIL 而 unsupported（S2-b3 修复轮 1）。修复轮 2
  （S2BP-R-302）：exec 丢弃判定，会把被 hide/block 的回答原样打印，所以 runner 模式下（产品执行器的 `codex::start`）一个 exec
  回合，除非其准入证明该实现没有会被丢弃的展示判定（`Admission::display_decision_absent`：exec 公开组选中的族要求
  `display_decision_absent` 且记录为 PASS，例如 0.166.0），最终文本都是无法识别判定的通知，并记 `adapter.diagnostic`
  （`final_text_withheld`，`why` 为 `display_decision_absent_not_proven`）；Agent 照常运行、回合照常结束（CR-054 第 4 节）。
  没有公开通道的回合同样没有证明，取通知。0.166.0 的 exec 回合保留其正文。直连模式（`codex::run`，只供 doctor live 比对
  令牌，不存储也不显示回答）不变。修复轮 3（S2BP-R-551）：证明还要求 transport 是该准入的合法分支，与授权
  （`Admission::grant`）同一判断（`branch`）：主分支即探测的 transport，或 Codex 探测 App Server 时 exec 回合的补充分支；
  且该 transport 公开组的 `family_selection` 记录为 PASS（不是 FAIL、NOT_RUN 或缺失）。因此 Claude、Pi 的记录即使带有
  exec 用例，或 exec 组只有 `display_decision_absent` 而无族选择，都不是证明。修复轮 3（S2BP-R-550）：
  `Admission::display_decision_absent` 与公开通道的 `Publisher::display_decision_absent` 有正反单元测试（NOT_RUN、缺失、空 exec
  组、哨兵、重复、未知用例、错族、跨 transport、族不要求该用例、未核实/文件变化/旧用例集的清单），并以变异检验。

**0.174.0 封闭子图的新成员（S1-c 方法，逐成员判定；分类写在 `codex-app-server-v2/schema-snapshot.json`）。**

| 成员 | 判定 | 依据 |
| --- | --- | --- |
| `item/agentMessage.moderation` | mapped（决定成员，严格读取器读取） | 最终回答的展示判定，CR-054 3.4 |
| `item/agentMessage.phase` | mapped（v1 为 reviewed_ignored） | 扣留分类，CR-054 3.1 |
| `AgentMessageModeration.{display, moderated, promptWellbeingResults}` | mapped | 读取器读 display/moderated；`promptWellbeingResults` 只核类型（数组或 null），不公开 |
| `AgentMessageDisplay` 三个变体的 `mode`、`version`、`annotation`、`trustedContacts`、`replacement`、`reason` | mapped | 读取器逐变体校验；只有类别名进入公开通知 |
| `AnswerAnnotation.{kind, subject}`、`AnswerReplacement.kind`、`BlockReason` 两变体的 `kind` | mapped | 同上；类别名来自 `kind` |
| `BlockReason.protectionType`、`BlockReason.trustedAccess` | mapped（只校验类型） | 绝不公开（CR-054 3.4） |
| `HelplineSubject`、`TrustedContacts` | 枚举定义（无对象成员） | 读取器按枚举值校验 |
| `item/agentMessage.{delivery, questions, memoryCitation}` | reviewed_ignored（同 v1，不变） | CR-054 第 10 节点名的“其他新成员”在 0.166.0 中已存在，v1 已登记为 reviewed_ignored；0.174.0 中定义不变，不投影 |
| `PromptWellbeingResult.{inputItemId, labels, scores}` | reviewed_ignored | 提示词评估结果，不投影 |
| `ItemCompletedNotification.contentTokenCount` | reviewed_ignored | schema 注明为完成遥测 |
| `item/mcpToolCall.environmentId` | reviewed_ignored | schema 注明为注册范围（“Registration scope, not necessarily the server's execution environment”），不投影 |
| `CodexErrorInfo` 新变体（anyOf 7→8，路径后移）与新枚举值 | reviewed_ignored（同 v1） | `codexErrorInfo` 整体不公开 |
| `UserInput` 第 4 变体的 `url`/`fileId`（anyOf） | reviewed_ignored（同 v1 的 `url`） | 非 text 输入不投影 |
| 登记表新键 `thread/search/partial`、`thread/section/changed` | 不投影（`unprojected`） | 不读取 |

v2 的受审键表是 v1 的副本加上述变化；0.174.0 录制 `app-server-read-file-success` 的每一帧都在其内。快照由独立读取器从
0.174.0 导出生成（同一读取器在 0.166.0 上逐节点复现 v1 的快照）。0.171.0 的 App Server 仍不接纳：它命中 v2 的选择谓词，但
子图与 v2 快照不同（`AgentMessageModeration` 无 `promptWellbeingResults`、无 `PromptWellbeingResult`、`CodexErrorInfo` 为旧
变体），`schema_closed=NOT_RUN`（CR-054 第 6 节：其源码未核实）。0.166.0 仍选 v1，行为不变。

**准入与用例。** 族表新增 v2（`final_answer_hold` 规则、参考版本 0.174.0 的 provenance/known-frames/录制 hash 与上述依据、
合成公开 fixture `codex-app-server-v2.json`、受审键与快照）；v1 只加选择条件。v2 的必需用例为 v1 的用例加
`hold_show`、`hold_hide`、`hold_block`、`hold_restricted`、`hold_unfinished`、`hold_streamed_restricted`，预期逐字段手写；
fixture 的帧均为合成（没有带非 null moderation 的录制）。按录制的 help 与 schema 导出跑整套：0.174.0 的 App Server 公开组
PASS（`schema_closed` PASS），exec 公开组仍只有 `display_decision_absent` FAIL；嵌入文件变化使 `SUITE_SET_SHA256` 重新计算。

| 族 / 版本 | 判定 | 依据 |
| --- | --- | --- |
| `codex-app-server-v2` / 0.174.0 | 加入（`recorded-reference`） | 上表逐成员判定；最终回答按 CR-054 扣留 |
| `codex-app-server-v1` / 0.174.0 | 不适用（选择 v2） | `agentMessage` 有 `moderation` |
| `codex-app-server-v2` / 0.171.0 | **不加入**，`schema_closed=NOT_RUN` | 见上 |

## S2-b4：智能体快照 C'' 上的录制与协议族准入（ADR-045；自测，非验收）

M4-T11 S2-b4 补齐 C'' = `snap-20261214-42be009140b6`（claude 2.1.346、codex 0.177.3、pi 1.10.0、node v26.13.0；
`tools/agent_snapshot.py verify` 录制前后均为 OK，闭包 `42be009140b6d9a7…`、`snapshot.json` `1457e9667b432094…`）所固定版本的
协议录制与协议族准入。方法与 S2-b3 相同：`record.py --cases … --agent-snapshot <C''>`，录制器与认证处理都不变（C'' 不需要
改录制器）。以下为自测记录，不是验收。

**录制（live，产品回归输入，不是 live 验收）。** 独占测试槽内依次三次 `record.py`（`--agents codex --cases app-server-read-file-success`、
`--agents claude --cases read-file-success`、`--agents pi --cases rpc-read-file-success`，均 `--agent-snapshot <C''>`；以
`PATH=/usr/bin:/bin` 和只保留白名单名字的环境启动，记录器把子进程的 PATH 换成 C'' 的），三个回合都在第 1 次有效，无重试
（预算 3 回合、至多 2 次重试）；新目录 `claude/2.1.346`、`codex/0.177.3`、`pi/1.10.0`，旧目录不变；`compat-manifest.json` 由
`record.py` 从磁盘重建，只新增这三项。三个 `provenance.json` 的 `identity_before` 等于 `identity_after`，`agent_snapshot` 为
`snap-20261214-42be009140b6`。codex exec 不录制（`codex-exec-v1` 已撤回，见下），没有 exec live 回合。

| 录制（`tests/fixtures/protocol/…/stdout.jsonl`） | 帧数 | SHA-256 |
| --- | --- | --- |
| `claude/2.1.346/read-file-success` | 7 | `3437d7a036fdedc56d6320f59ae99aea609e5031c8c4430f1d800a3cc1213a1f` |
| `codex/0.177.3/app-server-read-file-success` | 59 | `8109df5bdde9c61cb20c0053e0c02c229f5361226d2959d1d7cb08285f10a355` |
| `pi/1.10.0/rpc-read-file-success` | 214 | `82c2e27d96ae0d34b21cd45fe5bfb2e84489ae529d9f2ae16eff036e8fc716f5` |

codex 0.177.3 的 schema 导出 333 个文件，树 hash `f81bb4db79ea8d0d60aa1ac89100871dff485ce2b55b19f5aa1ccdc566962213`，
`ServerNotification.json` `8c62df3fbe7b913df98049db2e1a58ce88918b1b1ed5030fc1a5cee34a5a7bde`。

| transport / 版本 | 认证 | session / 实际模型 / 用量 |
| --- | --- | --- |
| Claude stream-json 2.1.346 | `AUTHENTICATED (live turn recorded)`（操作者登录，HOME 不变） | session `6e7679ee-b350-4b9d-b7ca-99045dd79234`；init 与 `modelUsage` 都是 `claude-opus-5-5`；result usage input 4、cache_creation 13341、cache_read 36826、output 127，`total_cost_usd` 0.1166492，`num_turns` 2；`api_retry` 0 |
| Codex App Server 0.177.3 | `codex login status` 退出 0（`Logged in using ChatGPT`） | thread `01a2762c-d816-7ba2-9013-f0c0aacea5be`、turn `01a2762c-e35e-7e41-bf5d-6ea3527b4355`；thread/start 报 `gpt-6.3-astra`（provider `openai`）；末次 `thread/tokenUsage/updated` total input 29764（cached 14814）、output 77，`modelContextWindow` 258400；`error` 通知 0；两条 agentMessage（`commentary`、`final_answer`）的 `moderation` 都是 `null` |
| Pi RPC 1.10.0 | `pi auth check` 退出 0，`ready`/`api_key`（只读检查） | session `01a2762d-415d-7094-b4c6-32315a7094a4`；`zai-coding-cn` / `glm-5.4`，thinking `max`；两条 assistant 消息 input 1209/1435、output 64/130（reasoning 33/100）、cost 0.00204076/0.00261428（`totalFromProvider` false），`auto_retry_*` 0；6 个 Pi 子进程的报告都是 uid 1000、无有效能力、`no_new_privs` 1、`auth.json`、`~/.pi` 与 `<C''>` 只读，运行中的入口（`<C''>/node/bin/node`）在本 case 的 scope 内，环境不含 `PI_MANAGED_INSTALL_ROOT` |

**准入（逐成员判定，不按版本字符串）。** 没有改变公开展示语义的成员，没有需要 lead 决定的 STOPPED 成员。

| 族 / 版本 / 成员 | 判定 | 依据 |
| --- | --- | --- |
| `claude-stream-json-v1` / 2.1.346 | 加入（`joined`） | 录制每个投影对象的成员都是 2.1.333 已有的，除下一行 |
| ↳ assistant 信封的 `wire_tool_inputs` | reviewed_ignored | 从 tool_use id 到该调用 input 的映射，本录制中等于 `message.content` 里 tool_use 的 `input`；不投影、不读其内容，投影仍读 `message.content` 的 tool_use input，展示不变。来源只有录制：可执行文件里该名字只出现在字符串池中，没有类型定义（审查时请注意这一来源限制） |
| ↳ `result.usage.iterations[]` 现为对象 | 已受审（reviewed_ignored） | S1-c 起 `iterations` 整体为 reviewed_ignored |
| ↳ `system/init` 的 `mcp_servers[]`、新帧 `system/commands_changed` | 不投影 | 两者都是已登记的不投影帧 |
| ↳ `--help` 新增 `--allow-account-switch`、`accept-program` 命令 | 无需判定 | 不是流成员，HoH 不使用 |
| `codex-app-server-v2` / 0.177.3 | 加入（`joined`，参考版本 0.174.0） | 导出只命中 v2（agentMessage 列出 `moderation`）；受审封闭子图（60 个节点）与 `schema-snapshot.json` 逐节点相同，`schema_closed` PASS，没有需要判定的子图成员；导出的变化都在子图之外：通知 `thread/sample/textDelta` 及 `ThreadSampleTextDeltaNotification`、`SpendControlUnit` 与 `SpendControlLimitSnapshot.unit`、`Turn.clientTurnId`、`PlanType` 与 `ApprovalsReviewer` 的取值、`ImageGenerationInputImage.path`、说明文字。最终回答扣留（CR-054）照旧适用 |
| ↳ 登记表新键 `thread/sample/textDelta` | 不投影（`unprojected`） | `thread/sample` 请求的临时文本（`requestId`、`delta`）；HoH 的 App Server 请求只有 `thread/start`、`turn/start`、`turn/interrupt`（`codex/app_server/requests.rs`），不会收到 |
| ↳ 录制新帧 `skills/changed`；`turn.clientTurnId`（turn/started、turn/completed、turn/start 响应） | 不投影 | 均为已登记的不投影帧 |
| `pi-rpc-v1` / 1.10.0 | 加入（`joined`） | 录制每个成员 1.8.0 已有或表中已受审：system 消息的 `sections` 新增 `model`（`sections` 整体 reviewed_ignored），`agent_end` 不投影；无新成员。类型来源相对 1.8.0（C' 副本）：pi-agent-core `dist/types.d.ts` 字节相同（`dbdda5a3…`），`docs/rpc.md`、`docs/json.md`、`docs/rpc-extension-ui.md`、`docs/rpc-commands.md`、`docs/cli.md` 字节相同，`dist/core/agent-session.d.ts`（`20a47452…` → `c3827999…`）只多两个私有成员并改写一处注释，pi-ai `dist/types.d.ts`（`c4563613…` → `00a1cb4f…`）增加 API 名 `google-interactions` 及其请求选项、provider 名 `google-ai-ultra` 与 `Model.rank`/`label`（模型列表元数据，只出现在整体 reviewed_ignored 的 `get_state` 响应 `data` 中），都不是流成员；known-frames 与 1.8.0 相同（26 键，来源相同）；`--help` 与 1.8.0 相同 |

族表（`families.json`）为三个版本各加一条 `joined` 参考版本（provenance、known-frames、录制的路径与 sha256、上表依据），登记
三个 known-frames，claude 的 `public_derived_from` 加入新录制；`claude-stream-json-v1` 的受审表多一个 reviewed_ignored 成员
`wire_tool_inputs`，`codex-app-server-v2` 的 `unprojected` 多 `thread/sample/textDelta`，`pi-rpc-v1` 只更新来源说明；映射修订
不变（claude 2、v2 1、pi 2，均未新增投影）。按 S2B3-R-200，claude 公开 fixture 增加带 `wire_tool_inputs` 的 assistant accept
探针，表若丢掉该成员，`reviewed_keys` 用例即不 PASS。三个新 known-frames 进入 `compat/definition.rs`，`SUITE_SET_SHA256` 由嵌入
文件重新计算（无手写摘要）。`codex-exec-v1` 不加 0.177.3。

**Codex exec 0.177.3：不接纳。** 0.177.3 的 `ServerNotification.json` 中 `ThreadItem` 的 `agentMessage` 变体列出 `moderation`，
exec 的 `display_decision` 规则判定为 No：按录制的 help 与 schema 导出跑整套，App Server 公开组 PASS，exec 公开组只有
`display_decision_absent` FAIL（exec 丢弃最终回答展示决定），exec 公开通道 unsupported；没有 exec 回合，也没有 exec 版本条目。

**Claude 2.1.346 的登记表只有录制的 6 个键（发现，未改录制器）。** C'' 的 `bin/claude`（sha256 `b76dfbed…0d06`，305,488,744 字节；
2.1.333 为 414,204,472 字节）是 Bun 字节码，`claude_known_frames` 的二进制规则找不到任何 `type:"system",subtype:"…"` 字面量
（2.1.333 有 83 个），因此 `claude/2.1.346/known-frames.json` 只有录制来源的 6 个键（`assistant`、`rate_limit_event`、
`result/success`、`system/commands_changed`、`system/init`、`user`）。族仍按 2.1.318、2.1.333 与 2.1.346 登记表的并集分类
（98 个键），所以 2.1.346 可能新增而未被录制的 system 子类型不在登记表中，到达时由适配器记为未知原生事件
（`AdapterUnknownEvent`）。
二进制中没有可靠的结构化来源，本切片不改录制器，交由 lead 决定是否另找来源。

**live 录制与快照的绑定。** S2-b2/S2-b3 的绑定检查（`tests/bundle/test_record_faults.py`）扩展到 `claude/2.1.346`、
`codex/0.177.3`、`pi/1.10.0`：三者同一个 `agent_snapshot` 块与 node，relpath 与 hash 处处一致（本机有登记时与 `snapshot.json`
比较），`identity_before` 等于 `identity_after` 与顶层身份，help hash 等于已提交 help 文件；claude 与 codex 一样由快照 launcher
（`<C''>/bin/claude`，无 node）运行 help 与 case，Pi 的 6 个隔离报告按 `pi_isolation_problems` 判定。13 个变异（claude 的 help 由快照外
launcher 或另一探针运行、help hash 或 help 文件 hash 不符、录制后身份变化、launcher hash 处处改变、`recorded_cases` 多出无目录的 case、
块闭包不符；codex 的 exec help 由 app-server help 代替、`recorded_cases` 缺 case；Pi 的 case 子进程为 root、release 为另一版本、
node hash 不符）都使检查变红；claude case 的 `meta.json` 改由快照外 launcher 运行也变红。

**持久化扫描白名单。** `scripts/product/persistence-whitelist.json` 为 `codex/0.177.3` 的 7 个文件（含 `help.txt` 与 6 个 schema
文件）加入与 0.174.0 相同形式、相同理由的条目（录制的 Codex help 与 schema 原文含持久化扫描的关键词，如 `migrate-nfs-db` 子命令
与合并策略值 `upsert`）。

**未做与 NOT_OBSERVED。** `thread/sample/textDelta` 与 2.1.346 可能新增的其他 system 子类型都未在录制中出现；
`crates/hoh-agents/src/known.rs` 文档注释中的已接纳版本列表与 `docs/m4-native-public-stream-sources.json` 的 family_candidate
未更新（不在本切片范围，报告给 lead）。

## S2-b5：live 回合才有的形状（DC-LIVESHAPE；自测，非验收）

正式运行第 6 次的 publicstreams 失败（T11S2D6-01..03）：live 回合会思考、在后台跑命令、得到带 `details` 的工具结果，而准入录制
都是只读文件的小回合，从没出现过这些形状。产品因此发布 `unreviewed_native_shape`，评审方判 `non-conformant`。本切片在同一快照
C'' 上补录两个回合，再按录制逐成员判定；没有放宽评审规则。S2-b5 本身与 fix 1b、1c 没有改变任何投影、`/v1` 或 AC；fix 1d、1e 按
lead 裁定映射 `is_api_error_message`（这条 API 错误消息不再是上下文样本，它的文本改为一条公开错误诊断，见“API 错误消息的规则”与
“API 错误消息的展示”），新增了投影，`claude-stream-json-v1` 的映射修订因此由 3 升为 4（fix 2，S2B5-LEAD-01）。

**录制器的增补模式。** `record.py --agents <agent> --add-cases <case> --agent-snapshot <C''>` 把新 case 录进已有的版本目录。
`--agents` 只列这些 case 所属的 agent：默认选中 claude、codex、pi 三个，每个被选中的 agent 都必须有 case（例如
`--agents claude --add-cases thinking-background-success`）。启动任何进程之前先
拒绝：未录制的版本、provenance 不绑定同一快照（`snapshot_id`、`closure_sha256`、`snapshot_json_sha256`）、实现不同、case 已存在；
help 变化在回合之前拒绝。已录制的文件逐字节不变，只有 `known-frames.json`（对全部 case 重新推导，丢键或丢来源即失败）和
`provenance.json`（原成员全部保留，`recorded_cases` 追加新 case，`additions` 追加本次运行自己的测量）改写。认证判定、启动方式、
命名空间与清理都不变。认证记录（`auth-status.json` 与 `additions` 中的 `auth_status`）只由白名单 `auth_status_record` 构造（fix 2，
S2B5-R-101）：`checked_at`、`command`、`exit_code`、`state`；pi 的 `result` 只留 `status`、`authType`、`provider`；codex 的登录输出
只在是审过的固定文本时原样保留，否则只记 `output_sha256` 与 `output_bytes`。留下的每个取值还要对照来源检查（fix 2b，
S2B5-R-200）：`checked_at` 必须是 `now()` 的时间形式（UTC、`+00:00`，到秒或微秒）；`command` 必须是录制器自己构造的 argv
之一（`codex login status`，或 `pi auth check --provider <P> --json --no-refresh`）；pi 的 `result.provider` 必须等于该命令的
`--provider`（操作者设置的 `defaultProvider`），`result.status` 只能是 `pi auth --help` 记载的 `ready`、`not_ready`、`invalid`，
`result.authType` 若有只能是 `api_key`；`state` 只能是录制器给该 agent 的状态（codex：`AUTHENTICATED`、`BLOCKED_AUTH`；pi：
`AUTHENTICATED (api_key, read-only check)`、`BLOCKED_AUTH`）；一条记录不带另一个 agent 的成员（codex 记录没有 `result`，pi
记录没有 `output`、`output_sha256`、`output_bytes`）。不符的取值在写任何文件（包括暂存目录）之前就被拒绝：三个生产者和
`Addition.merge` 都按认证检查失败结束运行（`BLOCKED_AUTH`，原因只写成员名，不写取值）；pi 回答里未记载的 `status` 仍按原来的
`PiProbeError` 拒绝，消息里也不带该取值。账号提示、邮箱或自由文本的登录行不会写入；已提交的认证记录经它映射后逐字节不变。
细节见 `tests/fixtures/protocol/README.md`。

**录制（live，产品回归输入，不是 live 验收）。** 独占测试槽内依次两次 `record.py`（先 pi，后 claude；以 `PATH=/usr/bin:/bin` 和
S2-b4 的同一组环境变量名启动），两个回合都在第 1 次有效，用了 2 个 live 回合，无重试（预算 4 回合、至多 3 次重试）；录制器在录制
前后各验证一次 C''，均为 OK。两个版本原有的 case 逐字节不变。

| 录制（`tests/fixtures/protocol/…/stdout.jsonl`） | 帧数 | SHA-256 | 认证 / 实际模型 |
| --- | --- | --- | --- |
| `claude/2.1.346/thinking-background-success` | 24 | `e12a653c0a26becc26ede739cb402f09c54b60c801f5f4265cecaa98ef98acc9` | AUTHENTICATED (live turn recorded)；`claude-opus-5-5` |
| `pi/1.10.0/rpc-tool-details-success` | 190 | `83e0a3e7aebb6f619bd49a5287a3c067f6cab54ce716db7d7f6c33f0007016b4` | AUTHENTICATED (api_key, read-only check)；`zai-coding-cn` / `glm-5.4`，thinking `max` |

**逐成员判定。** S2-b5 本身没有改变公开展示语义的成员，也没有 STOPPED 的成员或帧（fix 1c 与 fix 1d 的 STOP 见下文“API 错误与重试”
和“API 错误消息的规则”，fix 1e 按 lead 裁定落实，见“API 错误消息的展示”）。

| 形状 | 录制行 | 判定 | 依据 |
| --- | --- | --- | --- |
| claude assistant 信封的 `thinking_display`（字符串）、`thinking_duration_ms`（整数） | claude 7 | 产品表 reviewed_ignored；评审方封闭列表加这两个成员，`gate.rs` `ignored_member` 固定类型 | 只出现在 thinking 块的帧上：请求里的 `thinking.display` 取值，以及该块流式输出用了多少毫秒；thinking 块本身就不投影。2.1.333 可执行文件里的类型定义与说明与此一致（2.1.346 是字节码，只有名字） |
| pi `message_end` 中 toolResult 的 `details` | pi 85 | 产品表 reviewed_ignored；评审方在自己的 pi 字面表（`judge/gate/pi.rs`，L7）里单独判定，引 pi 85；该表不读产品族表，每行引显示它的录制行，没有录制的行引接纳它的审查记录，漂移测试要求两表相同 | pi-ai 1.10.0 `dist/types.d.ts` 的 `ToolResultMessage.details`（可选，类型由工具决定）。它是 `tool_execution_end.result.details` 在消息历史里的副本，投影仍只读后者的 `fullOutputError` |
| pi 失败回复的 assistant `message_start` 中的 `errorMessage`（字符串）、`durationMs`（整数）、`thinkingLevel`（字符串） | `_provider-faults/pi/1.8.0/rpc-fault-429-retry-after` 9 | 产品表与评审方 `gate/pi.rs` 分别判为 reviewed_ignored | 回复还没开始流式输出就失败时，pi-agent-core `dist/agent-loop.js`（1.8.0 与 1.10.0 逐字节相同）直接用最终消息的副本发 `message_start`，紧跟的 `message_end`（第 10 行）内容相同；错误文本只从 `message_end` 读取，若在 `message_start` 也读就会发布两次。另两个成员在 `message_end` 早已是 reviewed_ignored。pi-ai 的 `AssistantMessage` 把三者都列为可选，两个版本的定义相同 |
| claude `system/thinking_tokens` | claude 3、4、5… | 评审方 `CLAUDE_IGNORED`（产品表早已不投影） | 流式输出时对当前回复思考量的估计（`estimated_tokens` 及增量），不是 API 用量样本，也不是上下文占用；用量样本是 assistant 的 `message.usage` 与 result 的 `usage`，忽略它不会漏掉用量 |
| claude `system/background_tasks_changed` | claude 11、17 | 同上 | 后台任务列表，无用量 |
| claude `system/task_updated` | claude 15 | 同上 | 后台任务的状态变化，无用量 |
| claude `system/api_retry` | `_provider-faults/claude/2.1.333/fault-429-retry-after-short` 2、3 | 评审方 `CLAUDE_IGNORED`（产品表早已不投影） | Claude 自己重试失败请求时的通知（`attempt`、`max_retries`、`retry_delay_ms`、`error_status`、`error`）；不是用量样本，不是上下文占用，也不是回合结束 |
| claude result 的 `api_error_type`、`api_error`（字符串） | `_provider-faults/claude/2.1.333/fault-usage-limit` 4 | 产品表与评审方封闭列表分别判为 reviewed_ignored，`gate.rs` `ignored_member` 固定为字符串 | 最终失败的 result 在早已审过的 `api_error_status` 旁边带的错误类别；result 只发布它自己的用量，错误类别不读取 |

上表各步（S2-b5 本身、fix 1b、fix 1c）只增加 reviewed_ignored 成员，这些步骤不改变映射修订（当时两族都是 3）；
`SUITE_SET_SHA256` 由嵌入文件重新计算。fix 1d、1e 映射 `is_api_error_message` 并新增投影，按下文“API 错误消息的展示”后的裁定，
`claude-stream-json-v1` 升为 4，`pi-rpc-v1` 仍是 3。按 S2B3-R-200，两族的公开
fixture 各加一条带新成员的 accept 探针和一条旁边多一个未知成员的 reject 探针。`known-frames.json`：claude 2.1.346 增加录制到的
5 个 system kind，pi 1.10.0 只是一个已有键多了 `recorded` 来源。

**仍然拒绝的形状。** 思考帧上的第三个未知成员、字符串或小数的 `thinking_duration_ms`、非字符串的 `thinking_display`、未知的
system 子类型、toolResult 里 `details` 旁的未知成员，都有各自的反例测试。`CLAUDE_IGNORED` 的十个名字（含 fix 1c 加入的 `system/api_retry`）由漂移测试逐一固定。

**与正式运行原始流的核对。** 第 5、6 次正式运行的 claude 与 pi 原始流（只读，未复制）按更新后的表逐帧核对，没有其他未评审的形状。
其中 pi 的 `details` 内容是 `piSetupExitCode`，它不在 pi 1.10.0 包内；录制里的内容是截断信息（`fullOutputPath`、`truncation`）。
`details` 整体不读取内容，两者判定相同。

**故障模式（DC-LIVESHAPE L8）。** 供应商报错后的重试也是正式运行会遇到的模式，所以 `_provider-faults/` 下的录制同样算准入依据。
pi 1.5.0、1.6.0、1.8.0 的故障录制共有 42 个失败的 `message_start`，三个成员的类型处处一致，每个都与下一帧 `message_end` 的
`message` 完全相同。两侧各有一个测试逐帧核对已提交的全部 pi 录制：产品不发布 `unreviewed_native_shape`，评审方全部接受；同一帧里
多一个未知成员，或把三者放到 `message` 之外，仍被拒绝。

**API 错误与重试（DC-LIVESHAPE Amendment 3，fix 1c）。** Claude 的故障录制（`_provider-faults/claude/2.1.325`、`2.1.333` 与
`claude/2.1.318/unauthenticated`）里有三类表外形状。`system/api_retry` 与 result 的两个错误类别成员按上表接纳；评审方不固定被忽略
帧类型的成员，所以 `system/api_retry` 只按帧类型列出。assistant API 错误消息的六个成员（`error`、`is_api_error_message`、
`api_error_status`、`api_error_type`、`api_error`、`api_error_params`）**STOPPED，两张表都没有加入**：这条消息由 Claude 在本地合成
（`message.model` 为 `"<synthetic>"`，用量全为 0），只把成员列为 ignored，产品就会把它的 0 当作上下文样本、把 `"<synthetic>"`
当作当前模型，并把错误文本作为助手发言公开，评审方的上下文规则 4 也会把它当样本，两边一致地算错。正确接纳需要产品
`public_stream.rs` 与评审方 `claude_context.rs` 各一条规则，超出本切片，由 lead 决定。在此之前产品仍拒绝该帧（`unreviewed_native_shape`
加缺口），上下文按下文“Claude 的上下文样本”第 5 条为未知而不是 0，当前模型不变；评审方对每个最终失败仍判 `non-conformant assistant`，
即 FAIL(a)，不是 BLOCKED。一个测试逐份运行全部 12 份最终失败录制并打印判定表；产品与评审方各有一个测试用“真实回合加最终失败”的
组合流，按录制手写期望值，锁住合成消息绝不是用量样本、上下文或模型。

**API 错误消息的规则（DC-LIVESHAPE Amendment 4，fix 1d）。** 产品与评审方各有一条自己的规则（D1、D3）：`is_api_error_message`
为 JSON true 的 assistant 帧不是主循环块，见下文“Claude 的上下文样本”第 1 条。产品在登记身份时跳过它（`public_stream.rs`
`claude_api_error`，与子代理帧一样，被守卫拒绝的帧也适用）；评审方在 `claude_context.rs` `parse_events` 中按自己的代码跳过它
（规则 1a）。因此在真实回合之后的最终失败中，失败 result 的上下文仍是该回合的 18068（2 + 285 + 17781，`claude/2.1.333/read-file-success`
第 5 行），当前模型仍是 `claude-opus-5-5`；此前（fix 1c）是未知。产品测试对全部 12 份最终失败录制逐一检查这一点。另有三个测试：
同一条消息改用真实模型名和非 0 用量（7 + 11 + 23 = 41）时仍被排除；标记为字符串 `"true"` 或数字 1 时，产品报 `unreviewed_native_shape`，
该帧仍是主循环消息，上下文为未知；评审方对组合流直接求值，结果相同。D2（把这条消息的文本作为去敏的错误诊断公开，并在两张表中接纳
六个成员）在 fix 1d 中 **STOPPED**：评审方的身份表 `judge/native.rs` 把 Claude assistant 的文本建模为 `public.message`，无法定位
产品发布的 `error/<offset>` 诊断，而该文件不在本切片范围内。因此六个成员仍不在两张表中，产品仍拒绝该帧（`unreviewed_native_shape`
加缺口），评审方对每个最终失败仍判 `non-conformant assistant`，由 lead 决定。

**API 错误消息的展示（DC-LIVESHAPE Amendment 4 D2 与 fix 1d 裁定 Q1–Q4，fix 1e）。** lead 选了选项 A，评审方的身份表 `judge/native.rs`
纳入本切片。产品（`public_stream.rs` `feed_mapped`）把 `is_api_error_message` 为 JSON true 的 assistant 帧的文本（各 text 块的文本，以换行
连接）作为该帧的一条错误诊断发布：`error/<offset>`，`activity = "error"`，完整，不带模型。去敏方式与 codex 的错误诊断相同（同一个
`part` 去敏函数，含密钥关键词的行整行替换为 `[redacted]`）。该帧不再发布任何 Message 部件，不是助手发言；它的 result 没有
`errors`，因此一次最终失败恰有这一条错误诊断。两张 claude 表都接纳六个成员，均以 `_provider-faults/claude/2.1.333/fault-usage-limit/stdout.jsonl`
第 3 行为据：`is_api_error_message` 为 mapped（boolean）；`error`（string）、`api_error_status`（integer）、`api_error_type`（string）、
`api_error`（string）、`api_error_params`（object）为 reviewed_ignored。其余 11 份最终失败录制带其中全部或一部分，类型相同；
`claude/2.1.318/unauthenticated` 第 2 行只带 `error` 与 `is_api_error_message`。产品表的 reviewed_ignored 没有类型位，所以五个类型只写在 sources 文本里（Q4），
产品守卫不检查它们的类型。评审方在 `gate.rs` 的 `claude_assistant_api_error` 中固定这五个类型，只作用于 claude assistant 帧（Q2）：
codex mcpToolCall 的 `error` 是 object，result 的 `api_error_status` 在 `claude/2.1.318/unauthenticated` 第 3 行为 null，都不受影响。
评审方的 `native.rs` 用自己的代码把该帧读成一条 `public.diagnostic` 条目 `error/<offset>`，不再读成 `public.message`（Q1）。
公开 fixture 加了一个带六个成员的 accept 探针，以及一个在旁边多一个成员的 reject 探针（S2B3-R-200）。

**映射修订升为 4（lead 裁定 S2B5-LEAD-01，fix 2）。** 修订保持不变只适用于只增加 reviewed_ignored 成员、不新增投影的变更
（S2B3-R-200）。fix 1d、1e 新增了 mapped 成员 `is_api_error_message`，并让此前被拒绝的帧发布一条公开错误诊断，这是新的投影，所以
`claude-stream-json-v1` 的 `mapping_revision` 由 3 升为 4；`pi-rpc-v1` 在 S2-b5 中只增加 reviewed_ignored 成员，仍是 3。各副本一起改：
`families.json`（及其记录的公开 fixture 与 reviewed-keys 的摘要）、`reviewed-keys.json`、公开 fixture 中预期诊断文本的 `rev 4`，
以及测试断言。`test_027_01_s2b5_fix2_claude_stream_json_v1_is_revision_4_and_pi_rpc_v1_stays_3` 固定两族的值（只核对各副本相同的
`test_027_01_t11s1e_110_every_copy_of_a_family_mapping_revision_agrees` 看不出所有副本同时停在 3）。套件摘要随之变化，旧清单失效。

结果（自测，非验收）：12 份最终失败录制全部在 G 内，raw_usage 成立。按测试中手写的判定表（类别与 API 错误消息的行号），两种 coalesce 模式下都是
BLOCKED(E)，类别如下：
- auth：401、403、未登录；
- quota：429、usage limit；
- service：503。

没有 FAIL(a)，也没有 PASS。p4 测试对 `claude/2.1.318/unauthenticated` 的精确期望从 `Err("non-conformant assistant, 2")` 改为
`Ok(())`，这是 D4 写明的后果。评审方性质测试原先容许的 `Err("non-conformant assistant, 7")` 分支已删除，只接受手写值。
census（`census_l8.py`）中 claude 的产品表与评审方表均为 0。

## M4-T05 C2b 工具输出重读

`codex-app-server-v2` 映射修订 2 启用 `reduced_output_reread`，适用于该族通过公开组准入的实现（包括参考版本 0.174.0 和已加入的 0.177.3）。修订、受审键、schema 快照、公开 fixture 和重读实现均进入套件摘要，原 manifest 需重新验证。App Server v1、exec、Claude 和 Pi 不启用。所有族的缩减帧在没有产生重读任务时都保留 `native_frame_reduced`，该帧返回的部件一律不完整。

### 资格与顺序

stdout 读取器只为已准入且有原始副本句柄的通道提议重读。CR-041 缩减器须在原始管道上确认 `item/completed` 的 `commandExecution` 只有一个字符串被缩减，即键路径唯一的 `params.item.aggregatedOutput`。交付的标记须与该成员的解码长度和 SHA-256 相符。普通帧里的标记对象仍按类型错误处理，形似标记的字符串仍是普通正文。

读取器记录已映射的开始项（至多 64 个，每个 id 至多 256 字节）。表满只拒绝新 id，完成项只消费自己的开始项，其他回合结束不清表。候选帧连同接收位置 N 和一次性应答通道先交给驱动。驱动依据请求应答、当前线程与回合以及本回合内唯一的命令开始项判定，重复开始、路由不唯一或已停止都拒绝。读取器核对 N、id 和开始位置，等候最多 30 秒。拒绝、通道断开、超时或放弃时沿用未获准路径。拒绝原因和次数进入 `StreamReport`。驱动照常记录缩减诊断和带原始标记的 `adapter.item`。上述交接不改变 agentMessage 的 ONE-VERDICT 规则。

获准后，规范化器先对交付的原帧判重。只在检查受审键和进入命令分支时将输出标记临时换成空字符串。如仍有问题，按交付原帧拒绝。相同完成帧重放（包括重读失败后）不再发布，复用同一 id 的不同输出按 id 复用处理。先发布该帧本身带出的待合并部件，再按序发布重读部件，最后继续读取。每个重读部件的接收位置都是 N，原生部件 id 是 `item/completed/{id}`，块是 `tool/{id}`，流是 `output`，序号 `part` 从 1 起。

### 副本校验、去敏与缺口

以管道摘要为准，通过同一文件句柄每次定位读至多 64 KiB，读间让出执行权并检查放弃。第一遍不发布，核对原始前缀摘要、整个成员的解码长度和摘要。使用与缩减器相同的 JSON 字符串解码器。按整行聚合，行与正文部件各限 256 KiB 解码字节，含结尾 LF。更长的每一行独占一个扣留项，末行可以没有 LF。计划最多 4,096 项，只保存种类、长度和摘要。第二遍按计划逐项核对摘要，正文从刚核对过的缓冲区逐行去敏，命中关键词的行只保留 `[redacted]` 及原有 LF。任务不保留逐标记范围。读缓冲、计划、行或正文缓冲以及发送前的去敏正文容量总峰值上限为 936,237 字节（另有固定状态），计入 `reread_peak`。既有公开队列的 64 部件、1 MiB 限制不变。

| 情形 | 公开结果 |
| --- | --- |
| 全部校验通过，无超长行 | 只有最后一个正文部件可完整，写入前仍须满足同块已提交前缀覆盖 |
| 有超长行 | 每行一个 `native_tool_output_line_withheld` 缺口，后续短行继续发布，所有部件不完整 |
| 短读、I/O 错误、两遍任一校验失败或计划越界 | 从第一个未核实的部件起停止发布，记 `native_tool_output_mismatch` |
| 发布本帧待合并部件时放弃，重读任务尚未启动 | 非阻塞提交覆盖整个成员的 `native_tool_output_unfinished`（序号 1）和不完整的空结束部件（序号 2） |
| 重读期间放弃 | 非阻塞提交 `native_tool_output_unfinished` 及必要的空结束部件，再走读取器的放弃路径 |
| 公开通道关闭 | 立即停止，`public_gap` 记 N，`reread_unnamed_bytes` 记没有公开事实覆盖的解码字节上界 |

`first_offset` 和丢失正文的字节数按去敏后的公开字节计。缺口的 `withheld_bytes` 按解码字节计，终止缺口只计扣除已发送正文所代表的原字节和已开始发送的扣留行之后的剩余量。发送中断的正文由队列票据计入未记录损失，其序号不复用，可能留下序号空缺。中断的缺口由票据作为结束事实保留。未发送过任何正文时补一个不完整的空结束部件，已关闭的通道除外。进程在完成帧后立即退出时，排空宽限期仍可能令长任务中止。

五个合成 stdout 用例覆盖带去敏与超长行的获准输出、两个缩减成员、重复键、驱动拒绝和副本变化。它们使用真实帧读取器、同一规范化器和重读任务，驱动应答由 fixture 注入。预期包括握手诊断与刷新汇总，逐部件比较；现有逐帧用例仍用非合并模式。该组验证离线映射，真实驱动与持久化路径另测。

## 上下文占用字段（`context_used`）与记账分离（T11S2D5-R-105，DC-CTXUSE）

`PublicUsage` 独立携带 `context_used: Option<u64>`（`#[serde(default)]`，未知时显式序列化为 `null`），与累计记账字段 `input_tokens`、`output_tokens`、`total_tokens`、`cost_usd` 分离。`activity_view` 严格仅从 `usage.context_used` 与 `usage.context_limit` 计算上下文占比（不截断、不回退 `input_tokens`）；旧事件缺 `context_used` 键或为 `null` 时一律投影 `context = null`、原因 `missing_used`。

各生产者规则如下：

- **Codex App Server（`codex-app-server-v1`、`codex-app-server-v2`，`mapping_revision = 3`）**：`context_used = params.tokenUsage.last.totalTokens`，`context_limit = params.tokenUsage.modelContextWindow`；记账字段保持读取 `params.tokenUsage.total`。
- **Codex Exec（`codex-exec-v1`，`mapping_revision = 2` 不变）**：`turn.completed.usage` 为累计记账值，`context_used = null`、`context_limit = null`。
- **Claude stream-json（`claude-stream-json-v1`，`mapping_revision = 4`；DC-CTXUSE 时为 3，S2-b5 fix 1e 新增 API 错误诊断后升为 4）**：`context_used` 取本会话当前最新一条主循环消息首块的 `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`，规则见下节。`usage` 仍只在 `result` 帧发布。`result.modelUsage` 仅在单模型且其键或 `canonicalModel` 与样本 `assistant.message.model` 一致时提供 `context_limit`（没有样本或样本没有模型时不因此拒绝上限）；多模型或模型不符时 `context_limit = null`。
- **Pi RPC（`pi-rpc-v1`，`mapping_revision = 3`）**：`message_end`（`role == "assistant"`）当 `stopReason` 为 `"aborted"` 或 `"error"` 时该事件 `context_used = null`（不沿用、不报 0）；否则严格取 `usage.totalTokens`（仅当 `> 0`，缺失或为 0 则 `null`）；`context_limit` 保持 `null`（`missing_limit`）。

### Claude 的上下文样本：先认身份，再看用量（DC-CTXUSE Amendment 5 E1、E2）

“这条消息出现过”和“这个块能计量”是两件事，分开处理：

1. **主循环块**：`parent_tool_use_id` 键存在且为 JSON null 的 `assistant` 帧。缺键不是 null，子代理帧不算。`is_api_error_message`
   为 JSON true 的 `assistant` 帧也不算（DC-LIVESHAPE Amendment 4 D1）：这是请求失败后 Claude 自己生成的消息（录制里
   `message.model` 为 `"<synthetic>"`、用量全为 0），没有发生模型调用，所以它不是用量样本、不是上下文样本候选，也不是模型来源。
   当前样本仍是本会话最新一条真实主循环消息（第 4 条不变），因为没有模型调用产生新的上下文，占用没有变化；这不是用更早的值顶替
   未知值（第 5 条照旧）。由该标记判定，与模型名无关：标记为 true 时，即使模型名真实、用量非 0 也照样排除。只有 JSON true 才是
   该标记；其他类型的值不是 API 错误消息，该帧仍是主循环块（被守卫拒绝时按第 5 条为未知）。它的文本也不是助手发言：产品把它作为
   该帧的一条去敏错误诊断发布，不带模型（D2，见 S2-b5 的“API 错误消息的展示”）。
2. **登记**：每个主循环块在读取用量之前，就按（自己的 `session_id`，`message.id`）登记，不论它的用量是什么样。受审键守卫拒绝的块不发布任何内容，但同样登记。没有 `session_id` 的块可能属于任一会话，因此与任何同 id 的块视为同一条消息。
3. **本会话**：以 `system/init` 的 `session_id` 为准；没有 init 时，以第一个写明会话的主循环块为准。两个 init 的会话不同，或 init 被受审键守卫拒绝，则本会话无法确定，此后上下文一律未知。init 被拒绝不等于没有 init。
4. **当前样本**：最近一次压缩边界之后，最新一条首次出现的主循环消息。只看它的首块：三项都必须在场，用校验加法求和，显式 0 照常相加。
5. **未知**：首块缺任一项、和放不进 `u64`、没有 `message.id`、首块被守卫拒绝，或该块的会话与本会话或 `result` 的会话不同，`context_used` 都是 `null`。同一消息后到的块不能补救，更早消息的值也不能顶替。下一条本会话的新消息会重新给出值。
6. **压缩边界**只清当前样本。已登记的消息和会话都保留，所以边界之前出现过的消息不会在边界之后成为样本。被守卫拒绝的边界帧仍然是边界。

`system/init` 自此是受审帧：`type`、`subtype`、`uuid`、`session_id` 为 mapped（string），录制中见过的其余 29 个成员为 reviewed_ignored。前面各节把它记为登记的不投影帧，以本节为准。类型不符或出现未审成员时，按 `unreviewed_native_shape` 报告。合格的 init 仍只有既有的 `private_or_unmapped_native_frame` 诊断，不产生公开活动、用量、模型或时间。

公开载荷没有单独的原因字段。以上未知情形都以 `context_used = null` 持久化，投影给出 `context = null` 和原因 `missing_used`。

旧文未定、由 E1 定下预期值的情形如下。X = 7 + 11 + 23 = 41，Y = 7 + 11 + 55 = 73，Z = 7 + 11 + 46 = 64，窗口为 100；X′ 是 X 的另一个块，s 是本会话，t 是其他会话。

| 帧顺序 | 预期 | 依据 |
| --- | --- | --- |
| X 缺 `input_tokens` 或整个 `usage` → 压缩 → X′ | 未知 | X 在边界之前已经登记 |
| X 缺 `input_tokens` → 压缩 → Y → X′ | 73 | 边界之后只有 Y 是新消息 |
| X 首块缺 `input_tokens` → X′ 完整 | 未知 | 首次出现决定，后到的块不能补救 |
| t 的 X → s 的 X（中间有无压缩均同） | 41 | 登记的键含会话，t 的 X 不占用 s 的 X |
| t 的 X → s 的 Y → s 的 X | 41 | s 的 X 是更新的一条本会话消息 |
| s 的 Z → 新消息缺任一项，或求和溢出 | 未知 | 最新一条决定，缺值不沿用 64 |
| s 的 Z → 新消息的块被受审键守卫拒绝 | 未知 | 该消息出现过且没有计量 |
| s 的 Z → 没有 `message.id` 的块 | 未知 | 无法判断它是哪条消息 |
| s 的 Z → t 的任一块 | 未知 | 会话冲突的块使当前上下文未知，直到 s 的下一条新消息 |
| 没有 init，s 的 Z → t 的 Y | 未知 | 本会话是 s，缺少 init 不能免除已有的冲突 |
| init 的 `session_id` 为数字，或 init 有未审成员 → X | 未知，并报告 init | 类型不符是键表发现，不是缺失 |
| X → 被守卫拒绝的压缩边界 | 未知 | X 的测量早于最近一次边界 |
