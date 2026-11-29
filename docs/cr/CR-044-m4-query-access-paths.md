# CR-044 · M4 查询路由的 identity access paths

ID：CR-044
状态：DRAFT
批准人：待 CTO 按 Addendum 3 于实施落地、slice 5 round 4 通过后批准并 relock；本稿保持 DRAFT
日期：2026-11-28
关联：REQ-064 / AC-064-01，M4-T03；REQ-010 / AC-010-01 的 M4A-002；CR-028 §2、§5.1、C5；DC-M4T03S5a / DC-M4T03S5b / DC-M4T03S5c

## 1. 范围、来源与停止点

本稿只设计访问路径，不实现路由、不修改锁定文件、不冻结 candidate、不提交验收记录。查询登记严格绑定 `cc855cb9b0717bdda8dfabdea9ae8f45028c534d`、branch `task/M4-T03-queries`，该提交 `contracts/requirements.json` 的 SHA-256 为 `2b2bc4195223510207b4e68711fe1b8df6e76b3446051a53b26dcec4a7eff700`。文中的文件行号均属于这个提交，另标 `main` 或 revision 4 审计版本者除外。全部实验是 **自测，非验收**。

同一类问题已出现三轮：101/102 是整段历史加载；300/301/400/401/403 把线性工作藏到 SQL 或 helper；500/600 是按 Run/kind 的末 16 条截断身份，501 是 session union 内扫描，502 是按 candidate 过滤 INVALID 时遍历 PASS evidence，503 是窗口终点未绑定 H。DC-S5a 要求测量整个请求的 VM steps；DC-S5b 进一步要求每条语句登记、精确 identity seek、固定 H、注册缓存及 plan assertion。fix round 3 在 `cc855cb9` 已处理 501/503/504 与计数器问题，500/502/600 和 ui_task 仍按 rule 2 停止。本稿不重新宣称那些历史自测为本轮结果。

绑定的只读来源是 lead 的 `dc-m4t03s5a.md`、`dc-m4t03s5b.md`，两份 round-3 review、fix3 final，以及本工作区 `s5-fix3-design-blockers.md`。revision 3读取记录为 `.hoh-dev/self-tests/m4t03/cr044rev3-context-decisions.log`、`cr044rev3-review-claude.log`、`cr044rev3-prior-evidence.log`；revision 2读取记录为 `cr044rev2-binding-context.log`、`cr044rev2-corrections.log`，原稿来源记录为 `cr044-context-reviews.log`。历史测量仅按 §6 明示复用，不冒称本轮执行。

**Revision 4 的绑定依据：** CTO `cr044-cto-decisions.md` Addendum 3：round-2 Claude/Pi 均 PASS、无 critical/high；本轮纳入 301–305、401–403（§7）。301 选择批内写入后重读最大 seq，保留诊断事件；401 将回填子批预算与 live 原子 fanout 分开。主会话核对本轮两个 medium，不再启动设计 round 3。设计可进入实施；CR 仍保持 DRAFT，待004/MIGRATIONS/whitelist/OpenAPI等落地且 slice 5 round 4 通过，由 lead 在 main rev 34 或以后批准、重锁。**本轮不执行批准或 relock。**

**Revision 3 的历史绑定依据：** CTO `cr044-cto-decisions.md` 的 Addendum 2 覆盖早先 D-B/D-B1 的 acceptance 方案与 D-D 的整数 offset。round-1 Claude 为 FAIL（101–110），Pi 为 PASS（201–206）；全部发现的设计处置与未执行边界见 §7。本稿保留 D-A 的004放置、D-C/C1 的 Store write-once、D-D 的独立 Run winner 表与 D-E 的 evidence 索引。撤回冻结 spec 过滤、acceptance 复合索引、building generation 的 live 写入及整数 identity_offset。**仍为 DRAFT；自测，非验收。**

源码审计绑定 `cc855cb9b0717bdda8dfabdea9ae8f45028c534d` 与只经 git object 读取的 main `50d8fd60984866c6ce1e03a283c2b295bfcb11bc`。revision 3起点为 `d9ba82865be5bbb706052de9f1422ac11c2a67cb`。本轮起点为 `91e4eab604a9363f334275f8e1e2ebe8f0a62b74`；记录前缀 `cr044rev4-`，绑定来源与源码审计见 `cr044rev4-03-binding-inputs.log`、`cr044rev4-14-cli-closure.log`。`cr044rev3-*` 是历史材料。`cr044rev2-*`、`cr044rev-*`、`cr044-*` 均是历史材料，按 §6 标明复用。设计验证在独立 scratch 副本执行，不改产品源码与锁定 contracts，不把 component、生产函数诊断或预期红灯当成验收。

## 2. 登记边界与判定

登记覆盖 `input_page::{query*,has_earlier_birth_event,reconstruct_input_at_h,latest_run_kind_for_input}`、`timeline::{query*,validate_cross_run,fetch_window}`、`evidence_page::{query*,fetch_acceptance_rows,evidence_visibility_at_h,lookup_candidate_frozen_seq,is_deferred_evidence_published_at_h,run_spec_at_h,current_candidate_at_h,reconstruct_candidate_state_at_h}`、`ui_task::{ui_task,ui_task_in,task_phase}` 以及以下传递 helper：

- `ui::status_counted`、`ui::tail_hidden_counted` 的 `latest_kind` closure；它们全部转到 `query_sql::stmt`。
- `spec_review::work_of`；本路由只调用这个函数，没有调用 `spec_of` 或其它 spec-review 写入/调度函数。
- `commands::max_seq`。
- `pages::QueryStats::{query_row,query_row_optional,registered_row,registered_row_optional}`、`query_sql::{fixed_paths,timeline_paths,kind_sql_sets,stmt}`；通用封装不产生另一条 SQL，登记其实际参数 SQL。`kind_sql_sets` 由 `ProducedEventKind::ALL` 生成的完整 SQL 在附录中展开。
- `child_id`、cursor 编解码、`skills::phase`、`candidates::apply_transition`、`recovery::judgment`、时间解析和公开文本函数不执行 SQL。`Reader` 的入口 `mod.rs:3088–3131` 直接转发这四个 read-model，没有另加 SQL；`Reader::with`（:2582）只是 closure 包装。writer、migration 是实验建库路径，不属于 read-model 的传递 helper。

按执行点计 **60 项：52 项 SELECT、8 项 BEGIN/COMMIT**；复用 SQL 的不同定义点保留，不以文本去重掩盖出处。BEGIN/COMMIT 的 `EXPLAIN QUERY PLAN` 无数据访问节点，标作 N/A；没有把它们算成缺索引。12 项现有 `StmtId` 加 48 个 inline literal 来源点构成这个登记。其中 **15 项 BLOCKED，3 项 watermark 可用现有 schema 改写，其余 42 项可服务（含 8 项事务控制）**。完整 SQL、用途、精确键、上限、实际 plan 和处置均见附录，不只列出已知 finding。

“可服务”指 SQLite 工作与身份语义都满足 DC；`SEARCH run/kind` 并不能证明 input/task identity 被保留。固定 2/4/8 个 exact event IDs 后的排序是有界排序；6 个各有固定 W 的 UNION 子窗口也允许排序其固定集合。`max(seq)` 的现有 MIN/MAX 优化只有 `SEARCH events` 的计划文本，改用既有 `Watermark` 语句即可得到明确 rowid seek，不需要新 schema。`H == current_max` 的 mutable shortcut 无论 plan 多快都删除。

## 3. 最小身份扩展

### 3.1 扩展同一个 generation-scoped projection

在 `ui_event_index` 增加 `input_id`、`task_id`、`candidate_id`、`kind`。值来自事件的明确字段，必要时按事件 schema 从嵌套字段取值，不能反解或匹配 `child_id` 前缀。`child_id` 缩短 parent 的长度依赖 suffix 长度，家族成员不保证共享前缀；DC-S5b rule 3 的前缀建议在此明确改为 exact identity column seek。

索引采用 `(generation, identity, kind, seq)`，把 generation 放在 range 前。若沿示例把 generation 放在 seq 后，积累多个 generation 时可能在 range 内过滤旧 generation；本稿在等值前缀中先隔离 generation。可选 identity 用 partial index 排除 NULL，避免给普通日志增加三个无用索引项。`kind` 是原事件种类，**不是 class**，集中查询时分类规则不变。

四个 read model 在同一个读事务通过 `ServingGeneration` 取得 `active=1 AND index_ready=1 AND access_version=4` 的至多一代，并检查 H≤indexed_through；该查询与供 Host 用的最新构建 `BuildStatus` 分开登记（附录 B，原 Q56 的实施替换）。evidence 的 generation=0 cursor 必须改绑真实 generation，原0游标不视为有效新游标。后续 v4 重建保留可服务的 active v4 代并继续维护它，最终原子切换才使旧 cursor 410 CURSOR_EXPIRED；无代能服务 H 时，分页路由仍返回503 DB_BUSY、details.reason=index_rebuilding。

**CR044-104：getRun 在上述所有重建期间保持 HTTP 200。** 有 active v4 且覆盖 H 时，从它读取 ui.task；首次002回填或一次性003→004重建无可服务 v4 时，`projection.ui.task=null`，加法字段 `projection.ui.index_status={state:"rebuilding",generation:null,indexed_through:null}` 明示原因。ready 时该字段为 `{state:"ready",generation:G,indexed_through:I}`，读取与 getRun 的 H 同事务；无 RUNNING Task 时同样 task=null，但 state=ready，二者可区分。`input_states` 继续给出既定 `{run_id,watermark:H,limit,cursor:null}` 的 InputStatePageRef，marker 同时告诉客户端该引用尚待索引；不能用空数组冒充无输入。分页端点自行按上述503/410规则响应。新 marker 只暴露服务状态，不把内部子断点变成客户端协议。不得回退全历史扫描或当前 mutable Task。§5列出获批后需做的 OpenAPI 加法编辑，M4-T02消费、M4-T03提供；原 owner 不变。

input 的 accepted/queued/public/rejected/reserved/released 都用同一 exact input/kind 模板；状态事件的 deterministic exact event_id 查询仍可保留，但删除按 Run/kind 邻居查找的 fixture fallback。有效的非 canonical event_id 也必须从 payload 的 exact input_id 找到。Q10 的 project-scope 行保留原 `run_id=NULL`；在至多一条结果上使用既有 `event_belongs_to_input` 规则：`event.run_id == run OR (event.run_id IS NULL AND payload.run_id == run)`。正常 Run-scoped input.rejected 的 payload 不要求 run_id（CR044-206）；`input_id` 是项目库内唯一身份，不能跨 Run 复用。保留 terminal 前的 `upper_bound=min(H,first_terminal_seq)`；每种事实独立 `LIMIT 1`，排序至多固定种类数的结果。未知/损坏身份不能猜成另一个输入。

500/600 的两个 reservation/release seek 对所有 H 使用相同 SQL：`input_id = ? AND kind = ? AND seq <= H ORDER BY seq DESC LIMIT 1`。它们返回 immutable source seq，由既有状态转换规则合成状态。删除 `input_queue` 当前 reservation shortcut，旧 H 与当前 H 不分叉。

502 增加权威表索引 `evidence(candidate_id,outcome)`：证据在 evidence.rs:179–190 的权威行中直接绑定 candidate_id/outcome；:290–299 的 evidence.recorded 虽有 outcome/evidence_id，却不携带 candidate_id，:301–309 的 integrity.violation 仅条件发出，不能当作所有 INVALID 的统一候选事实。因而该复合身份事实只在 evidence 行直接完整，不能在 backfill 中编造 candidate invalidation event；相较再加 outcome 投影列并对每条 evidence 额外连接权威行，一个权威复合索引更小。SQLite 普通二级索引的隐含 rowid 排序使 exact candidate/outcome 的第一条 INVALID 可 `LIMIT 1` 取得，再以 `child_id(evidence_id,"evidence")` 的**完整** event_id 检查 seq≤H。不加 `evidence_id` 作 rowid 前的第三索引列，否则无法保证 rowid 顺序。INVALID evidence 只经共享 `CandidateTransition::InvalidEvidence` 生效，REJECTED 的 veto 规则不改。整个 candidate 状态重建对所有 H 调用，删除 evidence window 的当前 H mutable-state shortcut，以及 `evidence_page.rs:886` 的 `live_state == INVALID` 守卫：始终执行 INVALID evidence + event.seq≤H 的两次精确查找，再用共享状态转换规则处理，不能因 INVALID now 推导 INVALID at H。`run_spec_at_h` 的 :657 current-max 捷径也删除，所有 H 一律走 Q27–Q29。缺 immutable freeze fact 不冒充历史状态（CR044-204）。

`verification.round_opened` 的 fallback 改为 exact candidate/kind/seq 的第一条；`work_of` 改为 exact task/kind 且 seq≤H 的第一条。`task.rework` 改为 exact task/kind 且 seq≤H 的一次 seek。现有 run/kind 的 freeze/spec 生命周期查询本身有准确 Run 身份，可以复用；当前 candidate 的无 freeze event 回退不能用 mutable row 的 created_at 声称 H 可见。

完整 helper 核对还发现 `evidence_page.rs:595–605` 通过 task_id suffix 推导 round，失败时只猜 round 1..4；`:618` 虽然是唯一 event_id 点查，仍无法证明查到了该 evidence 的 round，且 `published[]` 的解码量随成员数增长。增加同 generation 的 `ui_evidence_publications(generation,evidence_id,seq)`，把 `verification.round_closed.published[]` 的每个 exact evidence_id 作为重建子身份；查询 exact evidence_id、seq≤H、LIMIT1。这是一个事件包含多个 evidence 的必要 fanout 投影，不在权威 evidence 行上制造 publication 真值。回填与 live 共用提取/转换规则；回填和 task fanout 使用同一个子断点机制，live 在事件事务内一次完成全部成员、不持久化 pending（401）。此项纳入阻塞登记，不能因主查询已有 UNIQUE index 而漏报。

实施接口（slice 5 impl2，供 M4-T02 S3 消费）：`Reader::ui_serving_index_status_in_tx(H)` 要求调用者已经打开读事务，并在该快照验证H不超过Watermark；返回能服务该H的active/ready/v4状态。独立读取使用 `Reader::ui_serving_index_status(H)`，它自己持有读事务。`Reader::ui_index_status()` 返回最新构建状态（含pending），不能拿它替代getRun的服务状态。`Store::ui_index_changes()` 是writer提交后发布的构建通知，Host订阅后检查并在Ready后等待再次唤醒；它不是OpenAPI字段。T02按本节既定三字段marker映射服务状态，无服务代时映射null，不把内部pending游标序列化给客户端。本分支仅提供上述Rust接口及getRun HTTP200回归，不声称已有`projection.ui`渲染。

### 3.2 ui_task：有界任务页、历史状态与历史首选任务

仅加 `(tasks.run_id,state,started_at)` 不能回答历史 H；依次遍历所有 task 再作 winner 比较也违反 DC。`plan.rs:245–312` 的 `plan.imported.tasks[]` 一事件可创建多 Task，`verification.rs:216–246` 同样一次生成多个 verifier Task；`tasks.created_seq` 是 Run 内顺序号，不能当成 `events.seq`。因此增加 **可删除重建的** `ui_task_facts` 子投影，并保留一事件一行的 `ui_event_index`，避免 timeline 重复。以下工作表与历史事实表全部属于同一 generation，不新增权威真值：

1. `ui_task_facts(generation,task_id,seq,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns)`：一个源事件影响多 Task 时每个 task 一行；同一事件同一 task 只写最终事实。`birth=1` 只出现在真实创建事件。`running_count=2` 明确定义为“至少 2”，只作唯一性判定。
2. `ui_attempt_heads`：backfill frontier / live writer 的工作状态，主键 generation/attempt_id；索引 generation/task_id/state/attempt_id。每次修改一个 Attempt 后查询该 task 的 RUNNING attempts `LIMIT 2`，完整区分 0、1、≥2。不会拿截断集合选最新 Attempt。
3. `ui_task_heads`：同一 frontier 的 task 状态与排名键；索引 generation/run_id/state/known DESC/started_sec DESC/started_ns DESC/task_id。这里只在 **writer/backfill** 中读首名，query route 永不读取 heads。

每个源事件由同一 reducer 生成 task/attempt 变化集合，更新 heads、task facts，再按变化身份映射到的 distinct Run 写入 **`ui_run_winner_facts(generation,run_id,seq,task_id NULL)`**，主键 `(generation,run_id,seq)`。一个源事件影响一个 Run 就一行，影响多个 Run 就各一行；多个 Task 属于同一 Run 时只写该 Run 的最终 winner。**ui_event_index 不增加 winner 列，原事件 run_id/scope 完全不改。** reducer 如何取得受影响 Run、真实生产者与无排名影响的项目级事件见附录 E。不是把 event.run_id 当受影响 Run 集合。

查询 `ui.task` 在 H 下用主键前缀 `(generation,run_id)` 与 `seq<=H`，倒序 `LIMIT 1` 取得最后一行，再按 task identity 读 task fact、元数据、work_of/rework。该行 `task_id=NULL` 明确表示没有 winner，直接返回 null，绝不继续找较早的非空行；无历史行也返回 null。source event 为 project scope 时也走这条相同查询。
Run 的任务分页由 `ui_task_facts` 的 birth index 提供固定 k≤500 的身份集合，然后每项 exact task/seq≤H 取最新事实。这是任务枚举与历史明细接口，不用它逐页扫完才计算 `ui.task`。同一创建事件内 task 数可能大，cursor 记录 `(birth_event_seq,task_id)`：先取 **seq 等于 cursor 且 task_id 大于 cursor** 的至多 k 项，再用剩余额度取 **seq 大于 cursor 且 seq≤H** 的项；各分支是独立的准确 seek，不用可能在同 seq 上跳过任意长前缀的 OR/row-value residual。两个窗口合并最多 k，按 event seq、task_id 排序。后续事件不改变旧页、旧 winner 或 next_cursor。cursor 同样绑定 Run/query/H/generation；已存在的 tasks 路由语义和属主不改变，本节定义的是 ui_task 内部可复用的历史身份页。

排名严格保持 M4A-002 / AC-010-01：只有 **Task 在 H 是 RUNNING** 才参加；时间来自它在 H **唯一 RUNNING Attempt** 的 `attempts.started_at`，不是 RUNNING 转换事件时间、Task 创建时间或旧 retry 的时间。已结束 Attempt 从 heads 的 RUNNING 索引区间移出；retry 新 Attempt 未 RUNNING 前不借旧值；两个 RUNNING、零个、缺失或解析失败都为 unknown。按解析后的 UTC `(seconds,nanoseconds)` 降序；同时间按 task_id 的 BINARY 升序；known 优先于 unknown；写入 unknown 时必须把 started_sec/started_ns 都归零，不能留下旧 retry 的排序键；全 unknown 仍按 task_id 升序。不要按 RFC3339 原字符串排序；规范化不同 offset、不同小数位但相同 instant 的测试必须同序。

**D-C/D-C1：Store 对每个调用者强制 started_at write-once。** `AttemptFacts.started_at=None` 继续表示“不更新”，不是清空；NULL→Some 允许首次赋值；非 NULL→相同字节值对该字段是 no-op，不绕过其它状态/租约检查；非 NULL→不同值，或绕过接口显式 UPDATE 为 NULL，均为内部不变量错误 `PersistError::IntegrityViolation`，整笔事务回滚。`attempts::move_attempt` 在状态 CAS 的同一事务检查旧值，并在每个 Store writer 连接安装 TEMP UPDATE backstop（`OLD.started_at IS NOT NULL AND NEW.started_at IS NOT OLD.started_at`），将拒绝统一映射为内部不变量错误。不能静默 COALESCE 掉错误输入。它是 Store 连接初始化与写入规则，不是另一次迁移回填；001–003 不改；DC-M4T03S5c 的 Task 决定字段加法见 E.5，started_at 仍取 write-once 源。

下表列出两个版本的全部生产首次赋值源、调用链与 SQL sink。文件行号通过 git object 读取核实，见 `cr044rev2-writer-audit.log`、`cr044rev2-audit-and-proof-inputs.log`；adapter 的真实赋值不能因 doctor 使用 scratch Store 而排除。

| 写入职责 | cc855cb9 file:line | main 50d8fd60 file:line | 发现 |
|---|---|---|---|
| runtime runner PREPARED→STARTING | `crates/hoh-core/src/persistence/runner.rs:948`（调用 :941） | 同文件 :944（调用 :937） | `AttemptFacts.started_at=Some(now)` |
| Claude standalone run() PREPARED→STARTING | `crates/hoh-agents/src/claude.rs:442`（step :435） | 同文件 :441（step :434） | `started_at: now()` |
| Codex standalone run() PREPARED→STARTING | `crates/hoh-agents/src/codex.rs:542`（step :535） | 同文件 :542（step :535） | `started_at: now()` |
| Pi standalone run() PREPARED→STARTING | `crates/hoh-agents/src/pi.rs:528`（step :521） | 同文件 :527（step :520） | `started_at: now()` |
| adapter 时间与公共 Store 转发入口 | `crates/hoh-agents/src/adapter.rs:1051`、`:1055`、`:1063` | 同文件 :1039、:1043、:1051 | now 返回 Some；step→Store::move_attempt，不能绕过不变量 |
| 三 adapter 的生产 doctor 调用者 | `crates/hoh-client/src/doctor/live.rs:148`、`:160`、`:171` | 同文件同行 | :1–5 明确独立 scratch Store；仍是生产路径，本轮未调用 agent CLI |
| Store 唯一 started_at UPDATE sink | `crates/hoh-core/src/persistence/attempts.rs:450`、`:451`、`:461` | 同文件同行 | 现有 COALESCE 可覆盖；实施在此拒绝不同非空值 |
| 新建 Attempt INSERT | `crates/hoh-core/src/persistence/attempts.rs:357` | 同文件 :357 | 不含 started_at，初始 NULL |

源码全量搜索的其它命中为读取、AttemptRow/报告字段或测试播种；main `hoh-agents/src/public_stream.rs:385` 是公开流对象的时间，不写 attempts。reconcile/cancel/settle 向同一 sink 传 ended_at 等字段、started_at 留 None。**未发现生产路径需要故意改写已有非空 started_at。** 上轮“adapter 同名字段不写 attempts、runner 是唯一生产写入源”的结论错误，已由本表替换。D-C1 撤回“发现其它首次赋值源即停止”；只有后续发现确需改写非空值的生产语义才停止并交 CTO。

实施轮须先红后绿覆盖两类真实入口：runner 接收派发，以及一个 standalone adapter 经 `adapter::step` 的 Store 路径；各自验证 NULL 的首次赋值成功、后续不同值被拒绝，同值不改变 start fact，并断言错误时状态/事件/lease 一并回滚。通过无外部模型的入口测试驱动 Store，不需为不变量测试启动真实 agent；其余两个 adapter 的公共 step 接线也须核对。另测原始 UPDATE backstop、缺失/不可解析时间与重放。

live 与 backfill 共用 reducer，在处理 Attempt 状态事实时按 attempt PK 读取持久 started_at 为不可变 start fact；旧 H 的 query 只读该代历史事实。PREPARED 不提前借用未来首次赋值，只有 H 的状态表明该 Attempt 是唯一 RUNNING Attempt 时才参与排名。**attempt.moved 不增加 started_at 字段；E.5 的 task_transition 仅说明同提交的 Task 转换。** 旧库仅来自本仓库预发布版本；历史覆盖无法恢复，既不猜原值也不合成新时间；缺失/不可解析保持 M4A-002 的 unknown。上述所有实际非空赋值均在 PREPARED→STARTING，为历史兼容提供源码依据，不声称已执行 write-once 的生产测试。

Task 生存期 reducer 覆盖附录 E 的真实 producer，新增 `runner.refused{reason:"repair_refused"}`（LEASED|RUNNING→BLOCKED）及 `candidate_ready`（IMPLEMENTED→VERIFYING）。现有 ui_task unwind 的十个 kind 不是完整来源表。实施时从生产 state transition 入口共用 reducer，并以真实 Store replay 逐 H 比较；不允许只让实验 payload 的 task_state 充当产品 reducer。

**CR044-101：building generation 在 ready 前只允许 backfill 写入，包含 ui_event_index 的旧/新 identity、iteration ranges、heads、facts、publications 和 winners。** live event 只在自己的提交事务维护 active、ready、access_version=4 的代；没有这样的代则仅保留权威事件等待回填。backfill 按 seq 升序，目标每批扩展到事务所见 committed max，不能把初始 target 当作永久终点。源事件只在完成全部子项的事务内执行一次普通 `ProjectionInsert`，禁止 `INSERT OR IGNORE` 跳过提前写错的行。全部子身份完成后，必须在该批所有写入（含诊断事件）结束后复用 WatermarkSeek 重读本事务可见最大 seq 为 W；W 包含事务自己的新事件，不能复用批开始的 max。GenerationAdvance 将 target_watermark 扩到 W，只有无 pending 且 indexed_through=target_watermark=W 时才在该最后消费事务内 deactivate旧代并 ready/activate新代。若新诊断尚未被 building 代消费，保持 building，下一子批从已完成 seq 之后继续，不能直接把 indexed_through 跳到 W。GenerationReady 必须恰好影响1行，否则整笔事务回滚，包括 GenerationDeactivate；0行不允许提交（303）。后续 v4 重建不在开始时 deactivate仍健康的 active代；003旧表不含v4身份，迁移时才一次性使旧代失活。单 writer 串行使最后消费事务与后续live提交无缝衔接。

**CR044-102/103：** `UiIndexStatus`/BuildStatus 与 Host progress key 都包括 `(generation,indexed_through,pending_seq,pending_key)`；`pending_key` 是最后已提交子项的稳定键及阶段，绝不是已处理个数。fanout 仅枚举不可变 payload 顺序或 `ui_task_birth_h` 的 `(birth_seq,task_id)`，不枚举会缩小的 heads。受影响 Run 持久化在同代 `ui_pending_runs`，用于最后按 Run 键发布 winner，重启不从已改变的 heads反推“是否变化”；详见 E.1。**≤500派生行/1MiB只约束backfill子批**（401），包含解码/携带的identity与fanout字节，批间让出urgent controls；未完成源事件不推进indexed_through、不对外暴露部分结果。Host 不因 seq不动而在键仍前进时退出；同键无进展必须诊断并等待可恢复条件，不能忙循环。

**CR044-105：** 新 reducer 对未分类事件或不完整身份返回带原因的空语义变化集，保留可确认的基础事件身份/公开诊断；不猜Task/Run、不抛进 `try_index` 的整代失效分支。诊断按generation/source_seq幂等，诊断事件本身为空变化集、不再产生诊断，避免递归。**301选择保留诊断事件并在批内写入结束后重读W**：沿用公开事件的seq/诊断通道，不新增generation诊断表及其读取/清理路径。若末批消费seq=S后追加诊断D>S，该批只能推进至S并延后Ready；在原generation下一子批消费D后再按新的W判定，不能提前Ready后靠hole repair补漏。live复用附录B已登记ServingGeneration；先完成源事件全部派生行、ProjectionInsert和LiveGenerationAdvance，再追加诊断。嵌套诊断以自己的seq完成相同原子路径；LiveGenerationAdvance用 `max(indexed_through,?2)` / `max(target_watermark,?2)`，外层即使再带较旧seq也不倒退。该单调更新只在该seq及之前全部事件已完整索引的前提下调用，不是跨空洞跳水位的许可。真实SQLite/写入失败仍显式返回并回滚，不能伪称索引成功。Host 的索引worker改为可再次唤醒的监督循环：ready后等待 durable 状态变化的通知；live投影故障记录/暴露未ready状态并唤醒；注册通知后再次检查状态避免丢唤醒，启动/reconcile也检查。失效旧代不可继续服务；若必须重建则创建/复用一个building代，沿上述同一次pass恢复，不每次重启另开代。该策略与现有权威iteration边界缺失的完整性错误分开，不把真实存储/缺失权威事实变成成功。

**CR044-401：live的完整变化集在其源事件同一提交事务内原子应用**，包括heads/facts/pending Run集合的事务内去重、publications/winners、事件identity与水位；不能套用backfill的500行/1MiB停批规则、不能提交部分fanout、不能在active/ready代留下pending_seq/key。live沿E.1同一不可变基集枚举；plan.imported/round_closed的成员由payload决定，run.cancelled则由源事件的明确Run scope和该source_seq之前不可变出生基集决定（现有payload只有state/at，不能把payload字节数当派生行数上界），不能漏掉隐式fanout。没有另加大小cap；逻辑工作量由源事件的完整成员集合界定（含这种Run取消的派生集合），不是声称所有事件都小于500行或1MiB。大payload可流式处理但不能分成多个live提交；失败时连同源事件整笔回滚。§7同时验证>500派生行提交与完整索引，并单列最大live fanout的写放大/提交延迟、AC-064-05快SSE可见p95和urgent等待；未测量前不声明性能达标。

历史revision 3的101在生产 inserted/index_event/backfill 的 scratch 副本复现旧稿错误，并验证修订路由规则与clean rebuild的1001行相等。102/103的Host集成与新fanout reducer尚不存在；本轮只执行SQL/键断点组件证明。105复现了现有损坏事件造成永久not-ready，空变化集与live-failure重新唤醒仍为实施轮设计，不冒称已修产品。精确证据边界见§6/§7。

### 3.3 Addendum 2 / CR044-201：evidence-only 完整数列与生产者上界

保留 Q23 今日的 `WHERE ar.evidence_id=?1 ORDER BY ar.rowid`、返回列和全部结果，不加 spec equality，也不改任何生产者或 release gate / verification / closing 读者。`AcceptanceForFrozenSpec`、`CandidateFrozenSpec` 和 `acceptance_results_evidence_spec` 提案撤回。冻结spec X之后可能采用同字节的revision Y，现有 app 会把Y的spec_id写入结果；按X过滤会把完整结果误变为空（Pi E2），因此必须保留Y及其原spec_revision/TEST membership/stale/orphan含义。不是把返回数截到246。

以下列出 **所有生产 acceptance 写行调用**；main固定为§1的50d8fd60。路径从仓库根起；`evidence::amend`只尝试被append-only guard拒绝的status更新，不增加行。全源码搜索只有下列两个INSERT sink，三处app调用共用同一构造器；测试裸SQL与可由外部Rust调用的任意Recording不是现有产品调用路径。

| 生产调用/约束 | cc855cb9 file:line | main file:line | 每条 evidence 的行数/次数 |
|---|---|---|---|
| check运行完成→record_evidence | `crates/hoh-app/src/verify/check.rs:1095` | 同文件:1066 | judge构造一次记录，至多一组单spec AC |
| attempt级记录→record_evidence | `crates/hoh-app/src/verify/check.rs:1268` | 同文件:1235 | 同一judge；至多一组；attempt marker不被closing的kind=check集合重复发布 |
| pending-record恢复→record_evidence | `crates/hoh-app/src/verify/check.rs:1767` | 同文件:1732 | 同一judge；即使重新判断时spec变化，已记录evidence在写行前返回，不追加第二组 |
| 共同judge/run_acceptance/AcceptanceRow构造 | `crates/hoh-app/src/verify/check.rs:1557/:1595`；`crates/hoh-core/src/persistence/candidates.rs:346/:363`；`crates/hoh-core/src/verification.rs:1064` | check:1524/:1562；candidates:246/:263；verification:1064 | 仅当run spec hash=冻结hash；criteria每AC一行；所有输出使用同一acceptance.spec_id，rows函数每criterion至多一行 |
| 即时或关闭后的晚到写行：evidence::record | `crates/hoh-core/src/persistence/evidence.rs:252`；去重:148–164；deferred:219；发布filter:249 | 同文件同行 | evidence_id唯一；同record幂等return、不同record拒绝。deferred=true则本次写0行；否则至多\|AC(spec)\|，固定record.candidate_id |
| 轮次关闭时发布deferred行：closing::reconcile_in | `crates/hoh-core/src/persistence/closing.rs:537`；closed guard:500；读原事件rows:200–238；published:643–654 | 同文件:536；guard:499；读rows:200–238；published:642–653 | 只发布原evidence.recorded内的单spec行；row.spec_id由judge总是提供，unwrap_or(run spec)在这些生产记录上不生效。不重算/变更原结果 |
| 唯一round成员与关闭次数 | `crates/hoh-core/src/persistence/verification.rs:171/:218/:220`；`closing.rs:162/:241/:649` | verification:171/:218/:220；closing:162/:241/:648 | 每round生成独立qa/reviewer Task；Attempt归属不变。一个evidence只能属于一个round；closed事件与行同事务，恢复不再关闭同round |
| amend与Store转发 | `crates/hoh-core/src/persistence/evidence.rs:43`；`mod.rs:1079/:2035`；`writer.rs:1155` | evidence:43；mod:1077/:2017；writer:1074；仅转发到同一record sink | amend拒绝并回滚；转发不生成新行，不增加发布次数 |

故两种 INSERT 是**互斥发布位置**，不是两次叠加：即时/晚到记录一次，或deferred在其唯一round关闭时一次。成功生产发布次数 `C=1`；对evidence e，`rows(e) <= C × max |AC(spec)| = |AC(s_e)|`，s_e是生产judge输出的规格，可与冻结时spec_id不同但通过同hash检查。跨N/16N保持同一冻结spec常量；本次完整规格为**246 AC**。不依赖库中历史长度，不引入Store cap，也不改变宽Recording接口。候选归属固定加既有四列PK/AC外键保证每AC至多一行。普通重录、crash恢复、close重试均不增加C。

由此现有 `acceptance_results_evidence(evidence_id)` 即可服务Q23；该登记从BLOCKED更正为“可服务（生产调用闭包）”，总数60不变、BLOCKED从16降为15。实施轮须以真实三入口、即时/deferred/晚到/恢复/重复close及同字节revision替换做producer上界与旧输出等价测试，并用调用点守卫防止新producer未审计即引入无界次数。当前Store可接受测试/外部构造的multi-spec Recording，故这不是schema对任意数据库的上界。若实施发现额外生产调用、一个evidence可再次发布不同spec，停止交CTO，不能偷偷加cap或过滤结果。

**CR044-205的备选处置：** 原D-B1的“新增Store单spec不变量”会缩窄Store可接受集合，原“复合索引+冻结spec过滤”会改变已有输出；Addendum 2均不采用。选择已核对的生产发布次数证明与原evidence-only索引，撤销 **CR044-ACCEPTANCE-INDEX**，保留一项D-E的权威索引例外。

## 4. 放置：D-A：新 004，不改写 003

`persistence/mod.rs:794–803` 编译期列出 001/002/003；`:836–839` 按 `user_version` 跳过 target≤version 的 SQL；`:851–856` 在锁内再检查版本；`:858–869` 检查外键；`:907–915` 拒绝高版本。`schema_migrations` 只有 version/applied_at，没有 SQL checksum；仓库 baseline hash 与数据库迁移记录不是同一机制。原地改 003 后，已是 user_version=3 的库会直接跳过新增列/索引，无法靠 relock 补救。

原稿 c55b0104 的只读调查记录：003 在 main 由 2894d6167d0451656a3a1af470f5c55af728df53 引入；当时本地 tags 只有 archive 类且没有 tag 包含该提交，工作树数据库路径清单为空。本轮不据此推断当前部署状态；没有读取主 checkout 的未跟踪数据库、其它 worktree 或 ~/.hoh，用户/开发环境是否已有持久 003 库仍为 UNKNOWN。M4-T09 已在 main 生产代码接入 003；c55b0104 的历史产品 Store 实验另行生成持久 003 夹具，其执行状态与实际行数以 §6 为准。D-A 已决定新增 `004_ui_query_identities.sql`，兼容已有持久003；实施时纳入 MIGRATIONS、persistence whitelist 和 baseline 的批准应用，本轮均不修改。部署未知不再是本稿待决前提。

004 对 rebuildable projection 采用空表换代：将旧 `ui_event_index` rename 成保留的 `ui_event_index_v3`，新建扩展的空 `ui_event_index`，旧的 5 个 named indexes 在旧表上保留，新表同形索引用 `ui4_` 名称，避免在迁移事务中 DROP 大表/重建满表。新增 identity indexes、task facts/heads 都建在空表上。旧 generations 标为旧 access version；开启新 generation 后同一 backfill 同时填旧身份、新身份、task facts 与 winner。无可服务v4时分页返回rebuilding，getRun按§3.1保持200和明确marker；事务 rollback 保留完整旧结构；旧 binary 拒读 004；普通 reopen 不重复升级或新建 generation。旧投影只在后续明确的有界维护中回收，本稿不授权删除权威行。 当前分支对五个旧 named index 的显式引用仅在 timeline/tests.rs:46–66；本次核对的 main 在 crates/tools 没有这些名字的消费者。实施轮须将该计划测试的预期名称更新为新表的 ui4_ 索引，同时保留原 equality/range/cardinality 断言，不能删除断言来迁就迁移。实际 route 的 TimelineWindow 使用新表同名 automatic PK index，未依赖这五个旧名字。

**CR-028 §2 :135（“迁移事务只建空结构”）的一项具名修订：CR044-EVIDENCE-INDEX（D-E）**，允许004在已有权威evidence上创建`evidence_candidate_outcome(candidate_id,outcome)`。Addendum 2撤销CR044-ACCEPTANCE-INDEX；004不再给acceptance_results建索引。保留的CREATE INDEX会读非空权威表，不能称作空结构；不新增/改写权威事实，不在迁移事务replay events或填projection。成本计入首次open、host-ready≤30s，backfill≤600s、总3600s留600s余量不变，超限交CTO。按D1提交独立Review；若越出D1则交所有者。

**CR044-106测量盲区：** CR-042 fixture的旧生产driver没有调用record_evidence（`task/M4-T03-release-impl:scripts/product/m4measure/fixture/CALLS.md:42`），evidence与acceptance_results都是0行，所以C5只能测两者空表开销，不能证明非空索引构建成本。round-1 Claude E5的独立release component实测：20,000 evidence建索引9.7ms；已撤回的4,920,000 acceptance复合索引0.93s；含二者的旧004整体迁移2.17s。这些是历史component样本，不是本轮测量、不保证任意容量的上界。§6给出本轮保留索引/改DDL的小规模测量；实施另做至少20,000 evidence的首次open component、记录规模和耗时，并与C5空表成本分开报告。正式C5仍必须执行、门槛原样，不能用component代替。

这不违反 CR-028 :133 “不产生…第二次回填”：002→004 在进入 UI backfill 前连续执行 DDL，然后 **一个** event pass 同时产出全部身份；既有 003 升级则是 :135 已允许的 schema 索引版本变化的一次 generation rebuild，不能先构建 003 完整投影再为本 CR 单独扫描所有 events。class 仍查询时计算。多身份 fanout 的子断点是同一次 pass 的续跑，不是新扫一遍历史。

核对 main 的 M4-T09 `ui.rs:69–91`：已经移除了从 mutable `attempts.session_id` 推断历史 identity 的行为；`:103` 仍同事务 INSERT 一条 ui_event_index；`:201` 是现有单次回填的 identity json_object。后续整合必须保留这一修复，在同一个 live INSERT 和同一个 backfill 字段提取/共享 reducer 中加本稿字段，不能把本分支旧 session fallback 带回 main。本稿只通过 git object 读取 main。

revision 3只读核对的 main 提交 `50d8fd60984866c6ce1e03a283c2b295bfcb11bc` 的 CR-042 已批准预建、来源绑定的百万 fixture；本分支尚无该变更。本稿不撤回 CR-042，也不把 scratch 库当其 fixture。C5、backfill≤600s、两克隆、kill/reopen、host-ready≤30s、总3600s留600s余量仍是门禁；正式执行按整合后的已批准基线。

**CR044-403：doctor/CLI无Host Store审计。** 在本轮基线91e4eab6（产品源码仍为cc855cb9）及git object读取的50d8fd60核对：`crates/hoh-client/src/doctor/live.rs:299–305`创建独立scratch Store；:234–241仅调用Reader::attempt / session读取诊断结果，不读input_page、timeline、evidence_page、ui_task四个read model。CLI入口`crates/hoh-app/src/main.rs:66`转交hoh_client::run；`crates/hoh-client/src/session.rs:41–44`经HTTP get_run、:59–61先ensure Host。检索hoh-client/src及main.rs的Store::/scratch_task/Reader四类UI调用，唯一Store创建点是上述doctor路径，没有额外无Host CLI scratch UI读取者；普通客户端经Host读取不属于此例。非空003升级后building在无Host下保持未ready不会影响这些现有调用，403确认关闭，无新增backlog；新增无Host UI调用者必须显式驱动回填或遵循rebuilding契约。没有启动doctor --live或任何agent CLI。

## 5. 拟议锁定条款逐项 before → after

| 文件/条款 | before | after（仅提案） |
|---|---|---|
| contracts/sql/001_initial.sql | 原字节、权威表定义和索引 | 原字节不变；仅 evidence 权威二级索引由004增加 |
| contracts/sql/002_spec_drafting.sql | 原字节 | 原字节不变 |
| contracts/sql/003_ui_observability.sql | 原字节、8 列 event identity projection | 原字节不变；已有库用 004，不改其版本记录 |
| 新 contracts/sql/004_ui_query_identities.sql | 不存在 | 下方完整 DDL；新增 generation access version/子断点、扩展投影与辅助索引；无权威事件改写 |
| CR-028 §2 :133 的索引最小集合 | ui_event_index 的 Run/iteration/attempt/role/session identity；class 不持久化 | 保留并补 exact input/task/candidate/kind；多 task 事件用同 generation 子投影；class 仍不存 |
| CR-028 §2 :135 的迁移范围 | 迁移事务只建空结构，不在事务中全量回填 | 投影仍只建空结构；仅CR044-EVIDENCE-INDEX保留，扫描/锁等待计入原host-ready≤30s，C5空表与非空component分开报告；acceptance索引提案撤销；越出D1交所有者 |
| CR-028 §2 :135 的断点 | indexed_through 表示已完成 event seq，≤500行/1MiB | 预算只约束backfill子批（含fanout）；pending_seq/pending_key为canonical JSON字节稳定键，Host进度键一致；live完整fanout同事件事务原子提交、无pending；批内最后写入后重读W，Ready恰好1行，否则整笔回滚 |
| DC-S5b rule 3 的 child_id range 建议（lead 文档只读） | 用 event_id 家族前缀范围找 reserved/released | 用 exact input_id/kind/generation + seq≤H；完整 deterministic event_id 点查仍允许；本稿不直接改 lead 文件 |
| requirements / acceptance scenarios / release-policy / checks / task owners | 既定AC、TEST、门槛、规模和属主 | 全部不变；原完整results数组与生产者C=1上界，无continuation |
| contracts/openapi.json 的 getRun.projection.ui | 无index_status | 加法增加§3.1的index_status ready/rebuilding对象；getRun保持200、InputStatePageRef形状保留；获批实施时编辑，本轮不动锁文件 |
| CR-028 M4A-002 / attempt 启动事实来源 | 排名仍取 H 下唯一 RUNNING Attempt 的 attempts.started_at；旧 attempt.moved 未携带该值 | AC/排序意义原文保留；Store 对 runner/三个 adapter 等所有 caller 强制 NULL 首次可写、同值 no-op、非空不同值报内部不变量错误；live/backfill 共读；attempt.moved 无新字段，缺失/不可解析为 unknown |
| ui_task 历史 winner | c55b0104 草案原型写 ui_event_index 的 winner 列，无法表达多 Run fanout | 独立 ui_run_winner_facts，PK(generation,run_id,seq)，每个受影响 Run 一行（含 NULL），保留事件 scope；附录 E 闭合映射 |
| acceptance lookup / 004 | Q23 evidence-only完整数组 | 保留SQL/索引/生产者；C=1生产调用证明≤\|AC(s_e)\|；撤回冻结spec过滤与acceptance索引 |
| crates/hoh-core/Cargo.toml | rusqlite =0.41.0，features=["bundled"] | 实施时加 "blob"，使用Connection::blob_open只读分片；不升级版本。本轮不改Cargo文件（304） |
| scripts/product/persistence_scan.py（Addendum 4 配套） | 未认可 blob feature；原 SQLite 边界全部保留 | 只有同时加入 blob 写入拒绝、唯一只读 helper 的位置/字面量 true/返回类型检查及负例后，才将 blob 纳入 KNOWN_RUSQLITE_FEATURES；禁止在其它产品代码打开或传出原始 Blob |
| clippy.toml、crates/hoh-core/src/clippy_canary.rs（Addendum 4 配套） | 既有 disallowed-methods 及逐方法 canary | 保留原表，追加锁定 rusqlite 0.41.0 的 blob_open、write_at、write_all_at 禁用及调用 canary；标准 io::Write 路径由唯一只读类型边界及扫描负例封闭，不全局禁用普通文件 Write |
| tests/bundle/test_tools.py（Addendum 4 配套） | 既有 persistence scan 拒绝测试 | 追加 false/computed read_only、helper 外 blob_open、blob 写调用、原始 Blob 泄漏、helper 返回可写类型及 suppression 负例；旧断言不删除、不抑制 |
| Cargo.lock | 锁定rusqlite 0.41.0及现有依赖 | 实施时核对解析结果；本地0.41.0的blob=[]无新增依赖，预期lock字节不变，无版本/checksum改动；若解析实际有差异须随实现列明提交，不能声称本轮已修改（304） |
| baseline-lock.json 与 whitelist | 当前锁定集合 | 只有本稿获批后才添加 004 的 hash/白名单并 relock；本次保持原字节 |

304已核对锁定的本地rusqlite 0.41.0源码：Cargo.toml:77的 `blob=[]`、src/lib.rs:120–121的feature gate，以及src/blob/mod.rs:218的Connection::blob_open。因此E.1的incremental blob方案需要显式开启blob；bundled不会自动提供这个API。Cargo.lock:1172–1184保留版本和依赖集合；本轮只列出未来依赖编辑，不改Cargo.toml/Cargo.lock。

下方 schema 是本轮修订的完整 004 提案；仅在隔离scratch库执行诊断，不在产品工作树应用 migration。完整 replacement DDL 和逐条查询/计划由附录列出，避免审批仅凭散文。

<!-- CR044_GENERATED_SCHEMA -->

```sql
-- CR-044 DRAFT: proposed 004; never applied to the source checkout.
BEGIN;
ALTER TABLE ui_index_generations ADD COLUMN access_version INTEGER NOT NULL DEFAULT 4 CHECK(access_version IN (3,4));
UPDATE ui_index_generations SET access_version=3;
-- Backfill sub-checkpoints only. A live fanout is atomic and leaves no pending cursor.
-- Ready uses the post-write watermark and must affect exactly one row (Appendix C).
ALTER TABLE ui_index_generations ADD COLUMN pending_seq INTEGER REFERENCES events(seq);
ALTER TABLE ui_index_generations ADD COLUMN pending_key TEXT CHECK(
 (pending_seq IS NULL AND pending_key IS NULL) OR
 (pending_seq IS NOT NULL AND pending_seq>indexed_through AND pending_seq<=target_watermark
  AND index_ready=0 AND active=0 AND pending_key IS NOT NULL AND json_valid(pending_key)
  AND json_type(pending_key,'$.phase') IS NOT NULL
  AND json_extract(pending_key,'$.phase') IN ('tasks','publications','winners','finish'))
);
ALTER TABLE ui_event_index RENAME TO ui_event_index_v3;
CREATE TABLE ui_event_index(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    seq INTEGER NOT NULL REFERENCES events(seq),
    run_id TEXT REFERENCES runs(run_id),
    iteration_key TEXT,
    attempt_id TEXT REFERENCES attempts(attempt_id),
    role TEXT,
    role_epoch INTEGER CHECK(role_epoch IS NULL OR role_epoch>0),
    session_id TEXT REFERENCES sessions(session_id),
    PRIMARY KEY(generation,seq),
    FOREIGN KEY(generation,iteration_key) REFERENCES ui_iteration_ranges(generation,iteration_key),
    CHECK(iteration_key IS NULL OR run_id IS NOT NULL)
);
CREATE INDEX ui4_events_run_seq ON ui_event_index(run_id,seq,generation);
CREATE INDEX ui4_events_iteration_seq ON ui_event_index(iteration_key,seq,generation);
CREATE INDEX ui4_events_attempt_seq ON ui_event_index(attempt_id,seq,generation);
CREATE INDEX ui4_events_role_seq ON ui_event_index(role,seq,generation);
CREATE INDEX ui4_events_session_seq ON ui_event_index(session_id,seq,generation);
-- The replacement projection above is empty; add all identity columns before backfill.
ALTER TABLE ui_event_index ADD COLUMN input_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN task_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN candidate_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN kind TEXT;
ALTER TABLE ui_event_index ADD COLUMN effective INTEGER NOT NULL DEFAULT 0 CHECK(effective IN (0,1));
CREATE INDEX ui_events_effective_kind_h ON ui_event_index(run_id,kind,effective,seq);
CREATE INDEX ui_events_input_kind_h ON ui_event_index(generation,input_id,kind,seq) WHERE input_id IS NOT NULL;
CREATE INDEX ui_events_task_kind_h ON ui_event_index(generation,task_id,kind,seq) WHERE task_id IS NOT NULL;
CREATE INDEX ui_events_candidate_kind_h ON ui_event_index(generation,candidate_id,kind,seq) WHERE candidate_id IS NOT NULL;
-- CR044-EVIDENCE-INDEX: the only authoritative-index exception to CR-028 section 2, line 135.
-- Its nonempty build needs a separate component measurement: the C5 fixture has no evidence.
CREATE INDEX evidence_candidate_outcome ON evidence(candidate_id,outcome);
CREATE TABLE ui_run_winner_facts(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 run_id TEXT NOT NULL REFERENCES runs(run_id),
 seq INTEGER NOT NULL REFERENCES events(seq),
 task_id TEXT REFERENCES tasks(task_id),
 PRIMARY KEY(generation,run_id,seq)
);
CREATE TABLE ui_task_heads(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 task_id TEXT NOT NULL, run_id TEXT NOT NULL, state TEXT NOT NULL,
 known INTEGER NOT NULL CHECK(known IN (0,1)),
 started_sec INTEGER NOT NULL, started_ns INTEGER NOT NULL,
 PRIMARY KEY(generation,task_id)
);
CREATE INDEX ui_task_head_rank ON ui_task_heads(generation,run_id,state,known DESC,started_sec DESC,started_ns DESC,task_id);
CREATE TABLE ui_attempt_heads(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 attempt_id TEXT NOT NULL, task_id TEXT NOT NULL, state TEXT NOT NULL,
 started_at TEXT, PRIMARY KEY(generation,attempt_id)
);
CREATE INDEX ui_attempt_head_task ON ui_attempt_heads(generation,task_id,state,attempt_id);
-- A plan.imported / decision event can affect several task identities at one event seq.
CREATE TABLE ui_task_facts(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 seq INTEGER NOT NULL REFERENCES events(seq), task_id TEXT NOT NULL,
 run_id TEXT NOT NULL, birth INTEGER NOT NULL CHECK(birth IN (0,1)),
 state TEXT NOT NULL, running_count INTEGER NOT NULL CHECK(running_count BETWEEN 0 AND 2),
 running_attempt_id TEXT, rank_known INTEGER NOT NULL CHECK(rank_known IN (0,1)),
 started_sec INTEGER NOT NULL, started_ns INTEGER NOT NULL,
 PRIMARY KEY(generation,task_id,seq)
);
CREATE INDEX ui_task_birth_h ON ui_task_facts(generation,run_id,birth,seq,task_id) WHERE birth=1;
CREATE TABLE ui_pending_runs(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 source_seq INTEGER NOT NULL REFERENCES events(seq),
 run_id TEXT NOT NULL REFERENCES runs(run_id),
 PRIMARY KEY(generation,source_seq,run_id)
);
CREATE TABLE ui_evidence_publications(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 evidence_id TEXT NOT NULL, seq INTEGER NOT NULL REFERENCES events(seq),
 PRIMARY KEY(generation,evidence_id,seq)
);

UPDATE ui_index_generations SET active=0 WHERE active=1;
INSERT INTO ui_index_generations(generation,target_watermark,access_version,index_ready,active)
 SELECT coalesce(max(generation),0)+1,(SELECT coalesce(max(seq),0) FROM events),4,
        NOT EXISTS(SELECT 1 FROM events),NOT EXISTS(SELECT 1 FROM events) FROM ui_index_generations;
INSERT INTO schema_migrations VALUES(4,'2026-11-28T00:00:00Z');
PRAGMA user_version=4;
COMMIT;
```

<!-- CR044_END_SCHEMA -->

## 6. 实验成本与访问计划

<!-- CR044_GENERATED_MEASUREMENTS -->

登记 **60 项，15 项 BLOCKED，3 项可用现有 schema 改写 watermark，其余 42 项（含 8 个事务控制点）访问路径可服务**。这不等于 route acceptance：未注册点仍需统一 stmt，恒定开销也可能读取错误的身份。

下列历史数据均**复用 c55b0104，未在本轮重跑**；其 SQLite **3.54.1** 由本仓库锁定的 rusqlite/libsqlite3-sys 编译；不是拿系统 SQLite 的 EXPLAIN 冒充产品计划。SQL component 用同一锁定依赖独立解释原 REGISTER 和拟议 SQL；Store 成本探针仅添加到 `git archive cc855cb9` 的独立副本，tracked product source 没有编辑。`cr044-extract.py` 保存 inline SQL，Rust component 直接导出生产 REGISTER 的全部动态 SQL，`cr044-register.py` 逐项核对无遗漏。

c55b0104 的 100k 成本使用 debug libtest 的真实 `Store::open` / `scratch_task` / `Store::commit` / `debug_rebuild_ui_index`→生产 backfill。每个版本写 100,000 个合成事件、每批500；每条都带 input/task/candidate identity，10% 带合成 rank 变化，同时更新一个合成 Attempt head、做 LIMIT 2 唯一性查询并写一个 publication member，使各新增辅助索引实际承担写入。不是真实 Run/Attempt 全生命周期，不是 live agent。baseline 和 proposed 顺序执行、没有统计置信区间。两个版本均带同一新增字段提取，以隔离 schema 写入开销；所以 delta 不含相对原始代码的 JSON 提取增量，proposed 总时长包含它。

prototype 在既有 INSERT 后同事务 UPDATE 新 identity，再写 task heads/facts/winner；正式设计合并进原 INSERT，实验包含额外 UPDATE 成本，不能据此声称精确的最终 overhead。task_state/started_sec 是成本夹具字段，不是产品 reducer；它只含单 Attempt head、单 publication member 的代表性维护，复杂 fanout、多 Task/多 Attempt 状态转换与真实 producer reducer 尚未做完整成本建模。该限制不能被“上界”一词掩盖：额外 UPDATE 可能高估，未覆盖的工作又可能低估。

| c55b0104 的 100k product-writer 合成负载（旧 winner 列原型） | baseline | proposed | 差值 |
|---|---:|---:|---:|
| live 写入总秒 | 24.116684 | 31.815700 | 7.699017 |
| live µs/event | 241.167 | 318.157 | 76.990 |
| backfill 总秒 | 12.992704 | 18.056123 | 5.063418 |
| backfill µs/event | 129.927 | 180.561 | 50.634 |
| 按单克隆 1,000,000 event 线性外推秒 | 129.927 | 180.561 | 50.634 |
| DB bytes（保留两代） | 56,942,592 | 91,561,984 | 34,619,392 |

该旧原型 proposed 两克隆只按扫描部分线性相加为 **361.122s**，与 backfill 阶段 **≤600s** 比较；kill/reopen/reconcile、DDL、真实对象与 fanout、锁/噪声准入尚须同次 C5 测量。不能用这个外推判断 gate 通过。正式仍遵守 CR-042/CR-028 的 1,000,000 events、参考 profile、原时限和所有者决定。

c55b0104 在产品 writer 生成的持久 003 库副本上实际执行当时完整拟议 004（含旧 winner 列、不含 acceptance 复合索引；不是本稿的新 DDL）：生产 migrate 运行器（含 FK 检验）**0.164780s**；events 前后 **100,000** 行，旧投影保留，新投影0行，user_version=4，foreign_key_check 无行，运行器旧版本检查拒读4。本实验调用原生产 migrate，并验证 FK enforcement 恢复与同版本再次调用不增加 generation；未声称测过完整迁移故障矩阵或真实旧 binary 进程。

| evidence(candidate_id,outcome) 独立 CREATE INDEX（component） | 1,001 evidence | 16,001 evidence |
|---|---:|---:|
| 秒 | 0.019938 | 0.030872 |

该索引建在 component fixture 的权威表上；它是附加 DDL 成本测量，不是 Store::record_evidence 的全路径 live overhead。

| lookup（返回数量固定） | N=1000 VM steps | 16N=16000 VM steps | 比率 | FULLSCAN_STEP |
|---|---:|---:|---:|---:|
| InputReserved | 31 | 31 | 1.000 | 0/0 |
| InputReleased | 31 | 31 | 1.000 | 0/0 |
| InputReservedOldH | 31 | 31 | 1.000 | 0/0 |
| InputAbsent | 22 | 22 | 1.000 | 0/0 |
| InvalidEvidence | 17 | 17 | 1.000 | 0/0 |
| InvalidEventAtH | 15 | 15 | 1.000 | 0/0 |
| InvalidEventCurrentH | 19 | 19 | 1.000 | 0/0 |
| HistoricalTaskPage | 114 | 114 | 1.000 | 0/0 |
| HistoricalTaskSameSeq | 117 | 117 | 1.000 | 0/0 |
| HistoricalTaskDeep | 114 | 114 | 1.000 | 0/0 |
| TaskStateAtH | 27 | 27 | 1.000 | 0/0 |
| TaskStateOldH | 27 | 27 | 1.000 | 0/0 |
| 旧 winner 列 TaskWinnerAtH（撤回，仅保留历史测量） | 22 | 22 | 1.000 | 0/0 |
| 旧 winner 列 TaskWinnerOldH（撤回，仅保留历史测量） | 22 | 22 | 1.000 | 0/0 |
| RunningAttemptSummary | 22 | 22 | 1.000 | 0/0 |
| TaskHeadWinner | 17 | 17 | 1.000 | 0/0 |
| EvidencePublishedAtH | 20 | 20 | 1.000 | 0/0 |
| Baseline502 | 5027 | 80027 | 15.919 | 0/0 |

c55b0104 的 **31** 条旧 proposed lookup 的 N/16N VM-step 比率≤1.5，FULLSCAN_STEP=0，plan 无大表 SCAN/无 TEMP B-TREE；标量 watermark 的 `SCAN CONSTANT ROW` 是一个常量结果，不是表扫描。旧502的比率为 **15.919**，同时 FULLSCAN_STEP 仍为0，说明该计数独自不能证明有界。

上述旧实验中 N 是规模参数，events 实际为 2N+1（2001/32001），其中 N 条重复 task 历史和一条 INVALID 事件是显式组成；PASS evidence 为 N 条。最终绑定参数见 cr044-component-real-h.log / component-proposed-plans.json，未把 i64::MAX 当作路由可接受的未来 H。初次全历史上界探针另存为 range-max.json。 这组 fixtures 把一个 input 的重复事实、一个 candidate 的 PASS evidence、一个 task 的重复历史和 Run task 数同时扩大；ui_task 含深游标及同一源 seq 中间的 task_id 续页。它证明 SQL 访问路径的 cardinality，不证明完整 route、状态 reducer、HTTP 或 UI 行为；后者必须在实施轮红先完成。

原始数据：`.hoh-dev/self-tests/m4t03/cr044-cost.json`、`cr044-component-baseline-plans.json`、`cr044-component-proposed-plans.json`、`cr044-migration-result.json`。脚本、源文件摘要、命令全文/退出码和日志均保存在同目录 `cr044-*`。下面附录把决定所需 SQL 与 plan 入库，ignored 日志是本地重跑材料，不是依赖其存在才可理解本稿。

权威 evidence 索引插入维护也复用 c55b0104 的历史测量：两个副本均来自同一个产品 writer baseline 库，唯一 schema 差别是 evidence_candidate_outcome。预置 component 元数据后，各写 20,000 条合成 evidence，500 条/事务、WAL、synchronous=FULL、FK=ON。这里直接执行 SQL 以隔离新增索引维护，不冒充 Store::record_evidence 的完整生命周期或 live agent；插入 EXPLAIN 无读取节点（单 VALUES）。

| authority index 插入 component | baseline | proposed | 差值 |
|---|---:|---:|---:|
| 总秒 | 0.786861 | 0.811576 | 0.024716 |
| µs/evidence | 39.343 | 40.579 | 1.236 |

这是顺序单样本，缓存、分配和其它构建负载会影响差值；不把差值当保证或上界。原始数据 cr044-evidence-cost.json，两个源库保留 100k writer 数据；真实 record_evidence 全路径增量仍需实施轮与 C5/既有回归核对。

### 历史 revision 2 的可复用范围

`cr044rev2-proof.json` 的四个winner变体仍为21/21 VM steps；SQL未变，本轮不重跑。其冻结spec acceptance查询5680/5680和CandidateFrozenSpec 41/41已经随语义方案撤回，不能作为当前输出正确性的证明。旧004的0.020057s/0.038629s包含已撤回的acceptance复合索引，也不是本稿成本。revision 2以同一evidence写N个spec的裸SQL夹具只证明任意Store数据可无界，不能推翻§3.3对当前生产调用闭包的证明；不把旧反例冒充真实producer。

### Revision 3 历史测量：本轮未重跑

`cr044rev3-component.rs`链接仓库锁定rusqlite/libsqlite3-sys，SQLite **3.54.1**。新建001–004隔离库，N=1000与16N=16000；放大其它evidence、events、generations与pending Run集合。目标evidence的完整246行来自单spec Y，冻结身份X与Y同字节但revision不同；修订AcceptanceForEvidence与原Q23逐列/逐行完全相等，旧冻结X过滤返回0。夹具直接SQL播种，仅证明SQL语义/访问路径，生产调用C=1依据来自§3.3源码审计，真实producer回归仍NOT_RUN。

| 变更语句/边界 | N / 16N VM steps | 返回行N/16N | FULLSCAN_STEP |
|---|---:|---:|---:|
| AcceptanceForEvidence，完整246 AC | 6165 / 6165 | 246 / 246 | 0 / 0 |
| 缺失evidence / 其它evidence | 16 / 16；41 / 41 | 0 / 0；1 / 1 | 0 / 0 |
| ServingGeneration | 20 / 20 | 1 / 1 | 0 / 0 |
| BuildStatus（含pending key） | 18 / 18 | 1 / 1 | 0 / 0 |
| PendingRunPage，深键后k=5 | 39 / 39 | 5 / 5 | 0 / 0 |
| TaskHeadGet（删除未写phase） | 18 / 18 | 1 / 1 | 0 / 0 |
| ProjectionInsert / GenerationCreate | 103 / 103；52 / 52 | 写入，无结果行 | 0 / 0 |
| GenerationAdvance（完整子断点CAS） | 93 / 93 | 写入，无结果行 | 0 / 0 |
| PendingRunInsert / PendingRunDelete | 43 / 43；30 / 30 | 写入，无结果行 | 0 / 0 |

全部比率1.000，无大表SCAN/TEMP B-TREE。完整修订004 DDL component耗时 **0.016831s / 0.027438s**（1002/16002 evidence、1247/16247 acceptance行）；不是生产迁移runner、release首开或C5。单独保留索引的事务内时间见下表。DDL确认旧代access=3、新代/后建代默认4，空events代ready=active=1；pending/key五类非法组合都被CHECK拒绝，foreign_key_check为0。变更DDL的EQP重测在附录D，其余相同SQL复用历史计划，不重跑100k成本或已无关的acceptance索引成本。

CR044-101的scratch生产函数实验：将旧稿“live也调用building代index_event”的规则插入两批之间，最终末事件iteration/1而clean为iteration/3，预期红灯，cargo退出101；使用现有生产inserted路由时building代在批间没有该行，backfill追到新增seq=1001，1001个UiIdentity逐项与clean rebuild相等（PASS，product-code/synthetic events）。此探针仍使用003与既有身份字段；完整004身份、Task reducer、同时保留active代及TEST-064-01百万双克隆仍NOT_RUN。

CR044-103的scratch SQL/键断点实验：一个源事件取消601个Task，出生基集不变，6个Task子批＋winner＋finish，共8个提交边界。每个边界都由该测试进程登记自身PID/start后SIGKILL，再开同库按键续跑；全部6张投影/断点表与不中断运行逐行相等，601项无跳过、无剩余pending Run。旧“缩小heads集合+数字offset”反例仅处理360项、跳过241项。该组件使用附录SQL和产品bundled SQLite，**不是生产fanout reducer或Host循环**，不证明完整payload流式输入/500行1MiB集成预算；代码、每个子命令与退出码见cr044rev3-fanout.json及对应日志。

CR044-102/105的精确未验证范围：现有UiIndexStatus没有子断点，Host `host/mod.rs:663–668`以(generation,indexed_through)重复退出，故新fanout经过真实Host的多批推进为 **NOT_RUN（实施轮设计）**。105生产探针确认缺字段run.resumed在重复backfill后仍not-ready；“diagnostic+empty changes、不失效”、ready后live失败重新唤醒及无丢通知恢复为 **NOT_RUN（实施轮设计）**。这些缺口未用SQL组件PASS覆盖。

revision 3证据前缀`.hoh-dev/self-tests/m4t03/cr044rev3-`：production-tests.rs、production-proof.log（预期红灯及两个通过子例）、component.rs/component.json/component-measure.log、fanout.py/fanout.json/fanout-crash.log。命令全文、退出码、日志索引和摘要由commands.jsonl/command-index.md/evidence-manifest.json保存。


| evidence_candidate_outcome，事务内component | N秒 | 16N秒 |
|---|---:|---:|
| 单条CREATE INDEX | 0.000342 | 0.005447 |

### Revision 4：写后Ready、单调live水位与跨seq恢复组件

本轮只运行设计SQL组件，链接当前工作区锁定rusqlite/libsqlite3-sys（SQLite **3.54.1**），没有修改/编译产品reducer。旧稿规则的三个独立反例均按预期断言失败、进程退出101：301在末批追加诊断后仍Ready（through=1/max=2）；303在Ready匹配0行后提交Deactivate而失去active代；305的重复WinnerInsert被静默忽略。修订SQL/调用顺序组件退出0：末批保持building、同generation续批消费诊断，live源seq3/嵌套诊断seq4/外层再以seq3推进后through仍4，重开库无空洞；Ready零行整笔rollback保留旧active；Winner/Publication重复键均拒绝且rollback；canonical pending_key原TEXT CAS成功，等价但异空白的JSON返回0行。**这些是SQL/合成控制流自测，不是生产TDD或Host验收。**

302扩展组件播种**601个Task，出生seq1/2/3分别为120/240/241项**。按不可变birth键运行SameSeq/Page两个分支，边界1/3恰落在seq切换处，边界2/4/5位于同seq内。混合ACCEPTED、CANCELLED与合成的consult-finished IMPLEMENTED成员：420项实际取消，其余181项按guard保留；601项出生集合不缩小，最终winner为NULL。8个子批提交边界逐一由该组件登记自身PID/start后SIGKILL，再重开按原canonical key继续；六张投影/断点表与不中断运行逐行相等。该guard夹具按control.rs:558–562的排除条件建模，**不是生产consult入口或真实Host**；实际Host、多phase生产payload、事务内kill、流式字节限额及live-failure唤醒仍为§7实施任务。

| Revision 4修改/新增SQL | N=1000 VM steps | 16N=16000 VM steps | FULLSCAN_STEP |
|---|---:|---:|---:|
| GenerationAdvance | 65 | 65 | 0 / 0 |
| GenerationReady | 66 | 66 | 0 / 0 |
| LiveGenerationAdvance | 48 | 48 | 0 / 0 |
| PublicationInsert | 37 | 37 | 0 / 0 |
| WinnerInsert | 50 | 50 | 0 / 0 |

N/16N分别放大events与随后增加的generation行数，所有五条比率1.000，三个generation更新走PK；两个INSERT无EQP读节点。完整34条004在1000/16000 events的003组件库执行分别 **0.014200s / 0.018891s**；两库evidence/acceptance均0行，此数不代表非空权威索引成本。附录B/C共**49条SQL（36 lookup＋13维护）**全部prepare成功，旧60执行点登记/15 BLOCKED计数不变。未改变的历史查询成本按前文复用。

本轮没有测真实live大fanout的Store提交时长、写放大、快SSE p95或urgent控制等待，也没有重跑100k writer成本、非空evidence索引首开、百万C5、产品回归与release acceptance，均 **NOT_RUN**；§7第11/12条要求在实施轮记录这些量，不能用上述毫秒级DDL组件代替。

证据均在 `.hoh-dev/self-tests/m4t03/`，前缀 `cr044rev4-`：`23-red301.log`、`23-red303.log`、`23-red305.log`、`24-component-green.log`、`component.rs`/`component.json`、`25-fanout-proof.log`/`fanout.json`。命令、退出码、逐次kill/reopen原始日志见 `cr044rev4-commands.jsonl`；最终索引与工作区恢复点另存该前缀。本轮是**自测，非验收**。

<!-- CR044_END_MEASUREMENTS -->

## 7. 资格、不变内容与实施验证

依CTO Addendum 3，round-2独立Review均PASS，主会话核对revision 4后进入实施，不再开设计round 3；按**CR-003 D1 refinement**接受设计，分支CR保持DRAFT，直到实施落地且slice 5 round 4通过后由lead批准并在main rev 34或以后relock。仅CR044-EVIDENCE-INDEX具名修订CR-028的空结构迁移条款，原host-ready/回填/总时限保留；C5空表盲区与非空component分开记。acceptance保留原生产者/读者/output；getRun加法marker补齐重建可用性，不改变owner。started_at write-once、独立Run winner与共享reducer仍是获批后实施内容。没有新的CTO裁决前置；本稿不执行正式APPROVED状态变更，也不是候选或验收PASS。若新的生产路径推翻C=1、真实成本超限或Review认为越出D1，按既定停止条件交CTO/所有者。

**16项round-1发现的历史处置（证据为revision 3；本轮补强见后表）：**

| finding（原级别） | 本稿处置 | revision 3证据 / 实施边界 |
|---|---|---|
| 101 high | §3.2/附录C：building只由backfill写，最后消费事务切代，普通INSERT | 生产函数旧规则红/修订路由等价PASS；完整004/百万双克隆NOT_RUN |
| 102 medium | UiIndexStatus与Host四元进度键含pending_seq/key | 实际Host多子批测试NOT_RUN；不得用直接backfill或组件代替 |
| 103 medium | E.1不可变birth/payload基集、稳定键、持久affected Runs | 601 Task/8边界SIGKILL组件PASS；真实producer/Host/多phase/事务内kill NOT_RUN |
| 104 medium | §3.1 getRun始终200，active v4服务或null+rebuilding marker，分页503 | OpenAPI加法提案列§5；HTTP组合测试NOT_RUN |
| 105 medium | 不可分类/缺身份→诊断空集；live故障重新唤醒监督循环 | 现有永久not-ready已复现；新reducer/Host恢复NOT_RUN |
| 106 low | §4明确C5两表0行，撤销acceptance索引，引用非空component | 历史E5及本轮DDL小规模；完整首开/正式C5 NOT_RUN |
| 107 low | DEFAULT4、旧行UPDATE3、三个创建点/Reader版本检查 | DDL/组件PASS；生产hole repair及Reader接线NOT_RUN |
| 108 low | 空events的v4 generation直接ready/active | scratch DDL空库PASS；Store无Host首事件回归NOT_RUN |
| 109 low | E.1字节含fanout输入/缓冲，流式键续跑、无整payload重复decode | 具体Rust输入/字节探针NOT_RUN，不能以601行SQL组件宣称证明 |
| 110 low | 删除heads.phase；pending_seq/key联动CHECK | 新SQL计划/五类拒绝PASS；Rust完整cursor形状校验NOT_RUN |
| 201 medium | §3.3三调用/两互斥sink，C=1，evidence-only原结果 | 两版file:line审计；246行/同字节Y SQL等价PASS；生产入口回归NOT_RUN |
| 202 medium | E.2补runner.refused repair与candidate_ready | producer源码核对；真实Store逐H replay补例NOT_RUN |
| 203 low | 与107同处置，主线三个点分别列明 | DEFAULT4/旧行3组件PASS |
| 204 low | 删除run_spec_at_h current-max与live_state INVALID守卫 | 登记Q27/Q37标注，SQL未变复用计划；旧H/当前H整页等价NOT_RUN |
| 205 low | §3.3记未选Store单spec约束/冻结过滤备选及撤销索引 | 不改任何producer/其他reader，不发明Store cap |
| 206 low | §3.1沿event_belongs_to_input的Run或project重定域规则 | Run rejected无payload.run_id及Q10子例列入实施测试 |

**8项round-2发现逐项处置（均保留原级别）：**

| finding | Revision 4决定与落点 | 验证边界 |
|---|---|---|
| 301 medium | §3.2/C/E.1选择批内最后写入后WatermarkSeek，原代追完诊断后Ready；live先投影/单调推进、后追加诊断 | §6旧规则红/新SQL组件绿；§7第9条生产红先仍待实施 |
| 401 medium | §3.2/§5/E.1明确500行/1MiB仅backfill；live完整fanout原子提交且不留pending | 第12条>500派生行生产提交及故障回滚，第11条live写放大/延迟；产品成本NOT_RUN |
| 302 low | 第8条birth跨多个seq、seq切换边界、终态及consult-finished成员 | §6扩展601项/8边界SQL crash proof通过；实际Host仍NOT_RUN |
| 303 low | 附录C Ready必须恰好1行，否则回滚Deactivate及整批；SQL明确building条件 | 第10条stale W/缺代/重复Ready故障与旧active保留 |
| 304 low | 保留incremental blob；§5列hoh-core Cargo.toml的blob feature及Cargo.lock预期无差异 | 本地0.41.0 API已核对；Cargo文件本轮未改，Rust接线NOT_RUN |
| 305 low | PublicationInsert与WinnerInsert改普通INSERT，所有重复为错误、整笔回滚 | 第8条恢复不重复，第10条重复键拒绝/rollback |
| 402 low | 附录B/C登记live复用ServingGeneration；pending_key canonical编码，CAS旧TEXT字节原样回传 | 第1/10条接线与等价但异字节JSON拒绝 |
| 403 low | §4 doctor/CLI Store调用审计带file:line：无Host scratch不读四个UI read model | 确认关闭，无新backlog；未运行doctor/live agent |

实施必须红先并保留既有有效断言（下列是待执行计划，不是本轮验收结果）：

1. **登记/计划与成本：** 覆盖60旧执行点及传递helper，拒绝未登记inline/dynamic SQL；事务控制N/A。新reader/writer语句逐条登记named SEARCH、等值身份、seq范围、返回界；generation的active/last-row和非SQL的payload字节读取也纳入。统计全部VM_STEP/FULLSCAN_STEP、执行/编译、payload解码/字节；N与16N（N≥1000）、首屏/深页/limit1/500各≤1.5×；有界窗口排序不能扩成全Run排序。
2. **500/600/input：** ≥20交错reserved/released、目标前后≥16其它事实、长ID不共享child_id前缀、terminal上界、Q10项目行、正常Run拒绝不含payload.run_id。所有H同一查询，相同H首/续页和next_cursor在追加后完全相等；cursor Run/query/H/generation、重建410、空页保持。
3. **502/204/evidence历史：** N/16N PASS后INVALID，INVALID在H前后、当前已INVALID但旧H未INVALID；REJECTED晚到INVALID保持REJECTED。始终两次identity seek并共用transition；删除两处current-max/可变状态捷径。spec同字节再采用、旧H与当前H、深页和尾游标均覆盖。
4. **201/producer bound：** 先红复现冻结X、同字节Y后记录时旧提案返回0；保持Q23原数组。真实check/attempt/recovery三个入口，直接/deferred/关闭后晚到/重复record/重复close/每点崩溃恢复，证明每evidence成功发布C=1，行≤完整\|AC(s_e)\|、返回列顺序/TEST/stale/orphan/deferred与原路由逐项一致。以生产构造器调用守卫钉住闭包；新入口或反例交CTO，不加cap。
5. **ui_task逐H replay：** 真实Store plan/verification/consult/supervisor/runner producer，Task与Attempt状态分离、多retry、0/1/≥2 RUNNING、missing/invalid/all unknown、同instant不同字符串、task_id决胜、NULL winner不回退。明确加入runner.refused repair的RUNNING→BLOCKED（winner必须移出）及candidate_ready的IMPLEMENTED→VERIFYING（历史state必须更新），并覆盖附录E真实Run与project-scope/recovery路径。
6. **started_at：** runner和一个adapter::step真实入口首次赋值成功、同值no-op、非空改变拒绝，状态/事件/lease回滚；其它adapter公共入口核对、TEMP UPDATE backstop和缺失/不可解析unknown。排序仍只用H时唯一RUNNING Attempt，不能借未来/旧retry时间。
7. **101/真实交错：** 两批回填之间通过生产writer提交至少跨两个iteration close之后的live事件；assert building代无提前identity、target追到新增committed max，完成后同H完整投影等于clean rebuild；覆盖initial002、003→004、已有active v4再重建，切代事务前后并发append，Pause/Cancel仍202。TEST-064-01两克隆的完整新旧身份均比较，不能只比行数。
8. **102/103/Host与故障：** 用一个真实plan.imported/run.cancelled/round_closed fanout事件跨多个≤500行/1MiB子批，必须启动实际Host循环并观察indexed_through不动而pending键前进直到ready。每个子批边界SIGKILL/reopen、事务内commit前kill，检查稳定payload键、birth同seq键及跨多个birth_seq的SameSeq→Page两分支；至少一个提交边界恰落在birth seq切换处，另一个在同seq中间。基集混合RUNNING、ACCEPTED/CANCELLED终态及已consult-finished成员，确认guard不改终态/已结束consult、cursor仍遍历完整出生集合；检查pending Run集合、NULL winner、无重漏、无shrinking-head offset（302）。杀后使用原generation续跑，控制请求在批间可处理。组件证明不替代这个测试。
9. **105/301恢复：** 未知kind、缺Task/Attempt identity、损坏payload在长数组末尾分别先红；诊断幂等、整事件空变化、后续有效事件能继续、无递归失效；预验证不得留下部分heads。ready后的live索引真实故障注入，Host已待机仍能重唤醒、durable状态/通知无丢失、重启续跑；真正SQLite错误仍显式失败。新增红灯：末批源事件追加诊断D，先断言该批不得Ready，原generation续批后D完整索引、through=W且H=W可服务；再追加live事件不能掩盖空洞，reopen不触发额外整代重建。live嵌套诊断覆盖源seq<S诊断seq及外层旧seq的再次advance，through不倒退、所有源/诊断identity齐全、无误503。含已有active v4的重建与首次无active两种情形。
10. **104/107/108/110：** 001/002/003→004、旧binary拒读、真实runner故障rollback、普通reopen不增代；fresh无Host也ready，三创建点access=4。后续重建保留active服务，无法服务H时getRun200/task=null+marker、InputStatePageRef不变，分页503；同事务H/ready/null语义一致。恶意/缺键/倒退键/cursor形状拒绝。heads.phase不再读取未写字段。303在Deactivate后注入stale W、错误generation、重复Ready，assert affected_rows!=1使事务回滚，旧active和该批前状态完整保留；305相同/不同内容的重复Winner及重复Publication都拒绝并回滚。402对pending_key只变空白/字段序的等价JSON作CAS负例，必须0行；原TEXT回传成功。
11. **109/401正式成本：** 含多Task/Attempt/Run/publication的真实fanout、>1MiB源文本与分片解析、字节和派生行写入探针、批间urgent延迟；adapter.item为主和reducer偏重两种release负载，kill/reopen全路径。另外单列真实live plan.imported/run.cancelled/round_closed最大fanout：payload字节/实际成员数、每表派生写行与源事件之比、事务开始至commit时长的原始分布/p95/max；同负载测AC-064-05快SSE commit→可见p95≤500ms，以及urgent Pause/Cancel入队→持久ACK等待（单独报告p95/max，不臆造新门槛）。commit时间与SSE可见延迟分开，不能拿SQL组件或100k均值代替；live原子事务可能延长urgent等待，超既定门槛交CTO、不用缩小成员数或套backfill限额解决。只用产品实现时长判断C5；预计两克隆回填超过约450s先交CTO（review风险线，非新gate）。host-ready≤30s/backfill≤600s/总3600s余600s及原AC/TEST/required/owner/规模全部不改。C5空evidence之外另测非空权威索引首开，不能把空表C5冒称非空成本。

12. **401/live原子fanout：** 真实Store在active/ready/v4代提交plan.imported与run.cancelled，各产生>500派生行，另覆盖round_closed多publication。提交成功且全部heads/facts/publications/winners/identity与独立重建同H逐项相等，through追到最终seq、pending为空；同时存在building代时live不提前写入它。事务中读者看不到部分变化；任一派生写入/commit失败均整体回滚、无已受理202的事件丢失。不得因超过回填子批预算拒绝合法live事件。

AC→证据：AC-064-01的查询界/索引重建对应1–4、7–12，AC-064-05的提交可见性/快SSE延迟对应11–12，AC-010-01/M4A-002对应5–6/10；正式done_when仍由冻结候选的既有计划与独立QA/Reviewer判定。本轮禁止freeze/run_check，未运行live agent、百万C5、完整产品回归或release acceptance。

## 附录 A：完整旧语句登记（cc855cb9）

<!-- CR044_GENERATED_REGISTER -->

行号是 SQL literal 的起始行；`query_sql` 行号是 StmtId 定义。`schema服务`含身份正确性，不只看是否出现 SEARCH。本附录旧 SQL 的 plan 均复用 c55b0104 的产品 SQLite 实测；见 `cr044-component-baseline-plans.json`。

| ID / file:line | 用途 | 等值 identity keys | DC 上限 | schema 001–003 服务 |
|---|---|---|---|---|
| Q01 `input_page:94` / `crates/hoh-core/src/persistence/input_page.rs:94` | 同一读事务 BEGIN | 连接事务 | 无行访问 | **N/A** |
| Q02 `input_page:96` / `crates/hoh-core/src/persistence/input_page.rs:96` | 同一读事务 COMMIT | 连接事务 | 无行访问 | **N/A** |
| Q03 `input_page:110` / `crates/hoh-core/src/persistence/input_page.rs:110` | Run 存在性 | run_id | PK，1 | **可服务** |
| Q04 `input_page:119` / `crates/hoh-core/src/persistence/input_page.rs:119` | 项目 watermark | 最大 seq | MIN/MAX seek，1 | **改 SQL，已有 schema** |
| Q05 `input_page:233` / `crates/hoh-core/src/persistence/input_page.rs:233` | 三个 birth kind × run/NULL 两 scope 的 seek window | run_id/NULL + kind | 每分支 LIMIT W；cursor<seq≤H；外层合并≤6W；W=768 | **可服务** |
| Q06 `input_page:411` / `crates/hoh-core/src/persistence/input_page.rs:411` | queued birth 去重 | 完整 event_id | 唯一行；seq<birth≤H | **可服务** |
| Q07 `input_page:425` / `crates/hoh-core/src/persistence/input_page.rs:425` | accepted birth 去重 | 两个完整 event_id | 最多2；seq<birth≤H；LIMIT1 | **可服务** |
| Q08 `input_page:439` / `crates/hoh-core/src/persistence/input_page.rs:439` | accepted fallback | 现为run/kind；要求input_id | 要求 exact input/kind；seq<birth≤H；k=1 | **BLOCKED** |
| Q09 `input_page:504` / `crates/hoh-core/src/persistence/input_page.rs:504` | canonical input lifecycle | 8个完整 event_id | 最多8；seq≤H；排序≤8 | **可服务** |
| Q10 `input_page:564` / `crates/hoh-core/src/persistence/input_page.rs:564` | question answered | 2个完整 command child event_id | 最多2；seq≤H；排序≤2 | **可服务** |
| Q11 `input_page:609` / `crates/hoh-core/src/persistence/input_page.rs:609` | queued neighbor fallback | 现run/kind；要求input_id | 要求 exact input/kind；accept<seq≤H；k=1 | **BLOCKED** |
| Q12 `input_page:653` / `crates/hoh-core/src/persistence/input_page.rs:653` | 用户公开块 identity | input_id | PK1；created_seq≤H | **可服务** |
| Q13 `input_page:661` / `crates/hoh-core/src/persistence/input_page.rs:661` | public message neighbor fallback | 现run/NULL+kind；要求input_id | 要求exact input/kind；seq≤H；k=1 | **BLOCKED** |
| Q14 `input_page:725` / `crates/hoh-core/src/persistence/input_page.rs:725` | Q10 rejected fallback | 现NULL run/kind；要求input_id | 要求exact input/kind；seq≤H；k=1 | **BLOCKED** |
| Q15 `input_page:789` / `crates/hoh-core/src/persistence/input_page.rs:789` | 当前H reservation shortcut | input_id+run_id | 现PK1；要求所有H一致 | **BLOCKED** |
| Q16 `input_page:803` / `crates/hoh-core/src/persistence/input_page.rs:803` | 已知 Attempt 的 reserved/released | 2个完整 event_id | 最多2；seq≤terminal/H；排序≤2 | **可服务** |
| Q17 `input_page:1029` / `crates/hoh-core/src/persistence/input_page.rs:1029` | latest_run_kind_for_input | 现run_id/kind；要求input_id | 要求exact input/kind；accept<seq≤terminal/H；k=1 | **BLOCKED** |
| Q18 `evidence_page:115` / `crates/hoh-core/src/persistence/evidence_page.rs:115` | 同一读事务 BEGIN | 连接事务 | 无行访问 | **N/A** |
| Q19 `evidence_page:117` / `crates/hoh-core/src/persistence/evidence_page.rs:117` | 同一读事务 COMMIT | 连接事务 | 无行访问 | **N/A** |
| Q20 `evidence_page:132` / `crates/hoh-core/src/persistence/evidence_page.rs:132` | Run项目与当前spec基础信息 | run_id→spec_id | 两次PK；1 | **可服务** |
| Q21 `evidence_page:142` / `crates/hoh-core/src/persistence/evidence_page.rs:142` | 项目 watermark | 最大seq | MIN/MAX seek，1 | **改 SQL，已有 schema** |
| Q22 `evidence_page:247` / `crates/hoh-core/src/persistence/evidence_page.rs:247` | evidence rowid窗口及关联元数据 | evidence.rowid；candidate/attempt/task/artifact PK | after<rowid≤H派生frontier；窗口W=512 | **可服务** |
| Q23 `evidence_page:512` / `crates/hoh-core/src/persistence/evidence_page.rs:512` | 完整acceptance/TEST/stale/orphan，原输出 | evidence_id，连接ac_id/spec_id | §3.3生产发布C=1，rows≤\|AC(s_e)\|（本规格246） | **可服务** |
| Q24 `evidence_page:553` / `crates/hoh-core/src/persistence/evidence_page.rs:553` | evidence recorded及deferred标记 | 完整event_id | 唯一行，Rust比较seq≤H | **可服务** |
| Q25 `evidence_page:577` / `crates/hoh-core/src/persistence/evidence_page.rs:577` | candidate frozen seq | 完整event_id | 唯一行，调用方比较H | **可服务** |
| Q26 `evidence_page:618` / `crates/hoh-core/src/persistence/evidence_page.rs:618` | deferred verification round publication | 当前round event_id；要求evidence_id membership | SQL单次唯一行；但调用方猜round1..4截身份 | **BLOCKED** |
| Q27 `evidence_page:663` / `crates/hoh-core/src/persistence/evidence_page.rs:663` | H处spec；删除:657 current-max捷径，所有H走Q27–29 | run_id/kind | seq≤H；DESC LIMIT1 | **可服务** |
| Q28 `evidence_page:676` / `crates/hoh-core/src/persistence/evidence_page.rs:676` | H之前原spec的后继事实 | run_id/kind | seq>H；ASC LIMIT1 | **可服务** |
| Q29 `evidence_page:687` / `crates/hoh-core/src/persistence/evidence_page.rs:687` | spec sha | project_id/revision | UNIQUE1 | **可服务** |
| Q30 `evidence_page:710` / `crates/hoh-core/src/persistence/evidence_page.rs:710` | H处current candidate | run_id/kind | seq≤H；DESC LIMIT1 | **可服务** |
| Q31 `evidence_page:723` / `crates/hoh-core/src/persistence/evidence_page.rs:723` | candidate immutable spec hash | candidate_id | PK1 | **可服务** |
| Q32 `evidence_page:736` / `crates/hoh-core/src/persistence/evidence_page.rs:736` | 无freeze事实的current candidate回退 | run_id | 现created_at/rowid DESC LIMIT1；缺H可见事实 | **BLOCKED** |
| Q33 `evidence_page:747` / `crates/hoh-core/src/persistence/evidence_page.rs:747` | current candidate回退的freeze检查 | 完整event_id | PK1 | **可服务** |
| Q34 `evidence_page:788` / `crates/hoh-core/src/persistence/evidence_page.rs:788` | candidate四种生命周期 | 4个完整event_id | 最多4；seq≤H；排序≤4 | **可服务** |
| Q35 `evidence_page:846` / `crates/hoh-core/src/persistence/evidence_page.rs:846` | round opened fixture fallback | 现run/kind；要求candidate_id | 要求candidate/kind；frozen<seq≤H；ASC k=1 | **BLOCKED** |
| Q36 `evidence_page:874` / `crates/hoh-core/src/persistence/evidence_page.rs:874` | 后继freeze导致supersede | run_id/kind | frozen<seq≤H；ASC LIMIT1 | **可服务** |
| Q37 `evidence_page:891` / `crates/hoh-core/src/persistence/evidence_page.rs:891` | 第一条INVALID evidence；删除:886 live_state守卫 | candidate_id/outcome | 要求exact outcome前缀+隐含rowid；k=1 | **BLOCKED** |
| Q38 `evidence_page:900` / `crates/hoh-core/src/persistence/evidence_page.rs:900` | INVALID事件H可见性 | 完整evidence event_id | 唯一行；seq≤H | **可服务** |
| Q39 `timeline:157` / `crates/hoh-core/src/persistence/timeline.rs:157` | 同一读事务 BEGIN | 连接事务 | 无行访问 | **N/A** |
| Q40 `timeline:159` / `crates/hoh-core/src/persistence/timeline.rs:159` | 同一读事务 COMMIT | 连接事务 | 无行访问 | **N/A** |
| Q41 `ui_task:66` / `crates/hoh-core/src/persistence/ui_task.rs:66` | 同一读事务 BEGIN | 连接事务 | 无行访问 | **N/A** |
| Q42 `ui_task:68` / `crates/hoh-core/src/persistence/ui_task.rs:68` | 同一读事务 COMMIT | 连接事务 | 无行访问 | **N/A** |
| Q43 `ui_task:105` / `crates/hoh-core/src/persistence/ui_task.rs:105` | Run的历史tasks | 现run_id；缺birth event事实 | 要求固定k的birth身份页+逐task H事实 | **BLOCKED** |
| Q44 `ui_task:124` / `crates/hoh-core/src/persistence/ui_task.rs:124` | Run的所有Attempt | 现run_id→task_id；缺H summary | 要求每task一条历史snapshot | **BLOCKED** |
| Q45 `ui_task:153` / `crates/hoh-core/src/persistence/ui_task.rs:153` | 倒放H后的task/attempt事件 | run/kinds；缺task identity | 要求per identity seq≤H；k=1 | **BLOCKED** |
| Q46 `ui_task:299` / `crates/hoh-core/src/persistence/ui_task.rs:299` | rework phase | task_id/kind | 要求seq≤H；k=1 | **BLOCKED** |
| Q47 `spec_review:205` / `crates/hoh-core/src/persistence/spec_review.rs:205` | readiness phase work_of | task_id/kind | 要求seq≤H；ASC k=1 | **BLOCKED** |
| Q48 `commands:899` / `crates/hoh-core/src/persistence/commands.rs:899` | ui_task当前watermark校验 | 最大seq | MIN/MAX seek，1 | **改 SQL，已有 schema** |
| Q49 `EvidenceFrontier` / `crates/hoh-core/src/persistence/query_sql.rs:36` | Last committed evidence row for one run (or project-scoped records) at H | run_id, kind, evidence_id | seq <= H; LIMIT 1 for one run/kind, then one UNIQUE evidence_id lookup | **可服务** |
| Q50 `Watermark` / `crates/hoh-core/src/persistence/query_sql.rs:153` | Committed project watermark | rowid frontier | One last-row B-tree seek | **可服务** |
| Q51 `RunExists` / `crates/hoh-core/src/persistence/query_sql.rs:154` | Run existence | run_id | One unique run_id | **可服务** |
| Q52 `IterationRange` / `crates/hoh-core/src/persistence/query_sql.rs:155` | Iteration interval | generation, iteration_key | One unique generation/iteration_key | **可服务** |
| Q53 `IterationRun` / `crates/hoh-core/src/persistence/query_sql.rs:156` | Iteration ownership | generation, iteration_key | One unique generation/iteration_key | **可服务** |
| Q54 `LegacyIterationRun` / `crates/hoh-core/src/persistence/query_sql.rs:157` | Legacy iteration ownership | iteration_id | One unique iteration_id | **可服务** |
| Q55 `AttemptRun` / `crates/hoh-core/src/persistence/query_sql.rs:158` | Attempt ownership | attempt_id, task_id | One unique attempt_id and task_id | **可服务** |
| Q56 `IndexStatus` / `crates/hoh-core/src/persistence/query_sql.rs:159` | 旧Current generation；实施拆ServingGeneration/BuildStatus（附录B，live writer复用前者） | rowid frontier | One last-row B-tree seek | **可服务** |
| Q57 `TailKind` / `crates/hoh-core/src/persistence/query_sql.rs:160` | Latest lifecycle fact for one run/kind | run_id, kind | seq <= H, LIMIT 1 for exact run/kind | **可服务** |
| Q58 `TailResumed` / `crates/hoh-core/src/persistence/query_sql.rs:161` | Run resume following incomplete | run_id, kind | incomplete < seq <= H, LIMIT 4 for exact run/kind | **可服务** |
| Q59 `TailReconcile` / `crates/hoh-core/src/persistence/query_sql.rs:162` | Reconciled resume predecessor | run_id, kind | seq < resume <= H, LIMIT 1 for exact run/kind | **可服务** |
| Q60 `TimelineWindow` / `crates/hoh-core/src/persistence/query_sql.rs:191` | One generation/seq window for all timeline predicates, including H13; no union branch or duplicate progress | generation, rowid, iteration_key | after < seq <= H; LIMIT <= TIMELINE_WINDOW_ENTRIES; filters only select payloads inside the window | **可服务** |

### Q01 · input_page:94

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
BEGIN
```

```text
(no EQP rows: transaction control)
```


### Q02 · input_page:96

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
COMMIT
```

```text
(no EQP rows: transaction control)
```


### Q03 · input_page:110

处置：登记到 stmt；缓存并计数。

```sql
SELECT EXISTS(SELECT 1 FROM runs WHERE run_id = ?1)
```

```text
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SEARCH runs USING COVERING INDEX sqlite_autoindex_runs_1 (run_id=?)
```


### Q04 · input_page:119

处置：换 WatermarkSeek：原 plan 未展开 PK/range。

```sql
SELECT coalesce(max(seq), 0) FROM events
```

```text
SEARCH events
```


### Q05 · input_page:233

处置：每个分支单独有界；外层排序不覆盖历史；保留分支续页证明。

```sql
SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id = ?1 AND kind = ?4 AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT ?7 ) UNION ALL SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id = ?1 AND kind = ?5 AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT ?7 ) UNION ALL SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id = ?1 AND kind = ?6 AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT ?7 ) UNION ALL SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id IS NULL AND kind = ?4 AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT ?7 ) UNION ALL SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id IS NULL AND kind = ?5 AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT ?7 ) UNION ALL SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id IS NULL AND kind = ?6 AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT ?7 ) ) ORDER BY seq ASC LIMIT ?7
```

```text
MERGE (UNION ALL)
LEFT
MERGE (UNION ALL)
LEFT
MERGE (UNION ALL)
LEFT
CO-ROUTINE (subquery-1)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-1)
USE TEMP B-TREE FOR ORDER BY
RIGHT
CO-ROUTINE (subquery-3)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-3)
USE TEMP B-TREE FOR ORDER BY
RIGHT
CO-ROUTINE (subquery-5)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-5)
USE TEMP B-TREE FOR ORDER BY
RIGHT
MERGE (UNION ALL)
LEFT
MERGE (UNION ALL)
LEFT
CO-ROUTINE (subquery-7)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-7)
USE TEMP B-TREE FOR ORDER BY
RIGHT
CO-ROUTINE (subquery-9)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-9)
USE TEMP B-TREE FOR ORDER BY
RIGHT
CO-ROUTINE (subquery-11)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-11)
USE TEMP B-TREE FOR ORDER BY
```


### Q06 · input_page:411

处置：登记到 stmt；缓存并计数。

```sql
SELECT seq FROM events WHERE event_id = ?1 AND seq < ?2
```

```text
SEARCH events USING COVERING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### Q07 · input_page:425

处置：SQL有界；strip_suffix身份推导不是完整逆变换，应由 InputEarlierBirth 统一取代。

```sql
SELECT seq FROM events WHERE event_id IN (?1, ?2) AND kind = 'input.accepted' AND seq < ?3 LIMIT 1
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=? AND rowid<?)
```


### Q08 · input_page:439

处置：最后4条可能截掉目标身份；InputEarlierBirth。

```sql
SELECT payload_json FROM events WHERE run_id = ?1 AND kind = 'input.accepted' AND seq < ?2 ORDER BY seq DESC LIMIT 4
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)
```


### Q09 · input_page:504

处置：登记到 stmt；缓存并计数。

```sql
SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE event_id IN (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) AND seq <= ?9 ORDER BY seq ASC
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=? AND rowid<?)
USE TEMP B-TREE FOR ORDER BY
```


### Q10 · input_page:564

处置：登记到 stmt；缓存并计数。

```sql
SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE event_id IN (?1, ?2) AND kind = 'question.answered' AND seq <= ?3 ORDER BY seq ASC
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=? AND rowid<?)
USE TEMP B-TREE FOR ORDER BY
```


### Q11 · input_page:609

处置：16 seq/4 row邻居不是identity；InputQueued。

```sql
SELECT seq, event_id, kind, payload_json FROM events WHERE run_id = ?1 AND kind = 'input.queued' AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT 4
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
```


### Q12 · input_page:653

处置：登记到 stmt；缓存并计数。

```sql
SELECT block_id FROM public_input_blocks WHERE input_id = ?1 AND created_seq <= ?2
```

```text
SEARCH public_input_blocks USING INDEX sqlite_autoindex_public_input_blocks_1 (input_id=?)
```


### Q13 · input_page:661

处置：两个各4条窗口虽有界仍截身份；InputPublic。

```sql
SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id = ?1 AND kind = ?4 AND seq >= ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT 4 ) UNION ALL SELECT seq, event_id, run_id, kind, payload_json FROM ( SELECT seq, event_id, run_id, kind, payload_json FROM events WHERE run_id IS NULL AND kind = ?4 AND seq >= ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT 4 ) ) ORDER BY seq ASC LIMIT 4
```

```text
MERGE (UNION ALL)
LEFT
CO-ROUTINE (subquery-1)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-1)
USE TEMP B-TREE FOR ORDER BY
RIGHT
CO-ROUTINE (subquery-3)
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
SCAN (subquery-3)
USE TEMP B-TREE FOR ORDER BY
```


### Q14 · input_page:725

处置：Run NULL不能代替input identity；InputRejected。

```sql
SELECT seq, event_id, kind, payload_json FROM events WHERE run_id IS NULL AND kind = 'input.rejected' AND seq > ?1 AND seq <= ?2 ORDER BY seq DESC LIMIT ?3
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
```


### Q15 · input_page:789

处置：mutable row 不是 H 的事实；删掉，InputReserved/InputReleased。

```sql
SELECT payload_json FROM input_queue WHERE input_id = ?1 AND run_id = ?2
```

```text
SEARCH input_queue USING INDEX sqlite_autoindex_input_queue_1 (input_id=?)
```


### Q16 · input_page:803

处置：SQL自身有界，但参数来自mutable shortcut；该路径随789删除。

```sql
SELECT seq, event_id, kind, payload_json FROM events WHERE event_id IN (?1, ?2) AND seq <= ?3 ORDER BY seq ASC
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=? AND rowid<?)
USE TEMP B-TREE FOR ORDER BY
```


### Q17 · input_page:1029

处置：last16之后再匹配input违反rule3；InputReserved/InputReleased。

```sql
SELECT seq, event_id, kind, payload_json FROM events WHERE run_id = ?1 AND kind = ?2 AND seq > ?3 AND seq <= ?4 ORDER BY seq DESC LIMIT ?5
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
```


### Q18 · evidence_page:115

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
BEGIN
```

```text
(no EQP rows: transaction control)
```


### Q19 · evidence_page:117

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
COMMIT
```

```text
(no EQP rows: transaction control)
```


### Q20 · evidence_page:132

处置：mutable spec仅作run_spec_at_h的基础，不能直接作旧H事实。

```sql
SELECT r.project_id, s.revision, s.sha256 FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1
```

```text
SEARCH r USING INDEX sqlite_autoindex_runs_1 (run_id=?)
SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?) LEFT-JOIN
```


### Q21 · evidence_page:142

处置：WatermarkSeek。

```sql
SELECT coalesce(max(seq), 0) FROM events
```

```text
SEARCH events
```


### Q22 · evidence_page:247

处置：c.state不作为当前H快捷答案；所有H统一immutable重建。

```sql
SELECT e.rowid, e.evidence_id, e.candidate_id, c.run_id, c.state, e.attempt_id, p.task_id, t.run_id, e.check_id, e.kind, e.outcome, e.mode, e.created_at, a.artifact_id, a.sha256, a.path, a.bytes, a.mime FROM evidence e LEFT JOIN candidates c ON c.candidate_id = e.candidate_id LEFT JOIN attempts p ON p.attempt_id = e.attempt_id LEFT JOIN tasks t ON t.task_id = p.task_id LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id WHERE e.rowid > ?1 AND e.rowid <= ?3 ORDER BY e.rowid ASC LIMIT ?2
```

```text
SEARCH e USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)
SEARCH c USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?) LEFT-JOIN
SEARCH p USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?) LEFT-JOIN
SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?) LEFT-JOIN
SEARCH a USING INDEX sqlite_autoindex_artifacts_1 (artifact_id=?) LEFT-JOIN
```


### Q23 · evidence_page:512

处置：保持evidence-only SQL与原完整数组，按§3.3生产发布次数C=1证明上界；注册缓存与计数。旧多spec裸SQL反例不代表现有生产调用，不能据此修改生产者。

```sql
SELECT ar.ac_id, CASE WHEN json_valid(ac.body) THEN json_extract(ac.body, '$.test_id') END, ar.spec_id, s.revision, ar.status, ar.reason FROM acceptance_results ar JOIN specs s ON s.spec_id = ar.spec_id LEFT JOIN acceptance_criteria ac ON ac.ac_id = ar.ac_id AND ac.spec_id = ar.spec_id WHERE ar.evidence_id = ?1 ORDER BY ar.rowid ASC
```

```text
SEARCH ar USING INDEX acceptance_results_evidence (evidence_id=?)
SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?)
SEARCH ac USING INDEX sqlite_autoindex_acceptance_criteria_1 (ac_id=? AND spec_id=?) LEFT-JOIN
```


### Q24 · evidence_page:553

处置：建议把H谓词写入登记SQL；恒定一次，不靠history filter。

```sql
SELECT seq, coalesce(json_extract(payload_json, '$.deferred_rows') = 1, 0) FROM events WHERE event_id = ?1 AND kind = 'evidence.recorded'
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### Q25 · evidence_page:577

处置：登记到 stmt；缓存并计数。

```sql
SELECT seq FROM events WHERE event_id = ?1 AND kind = 'candidate.frozen'
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### Q26 · evidence_page:618

处置：task suffix不可反解child_id；published数组可增长；EvidencePublishedAtH。

```sql
SELECT payload_json FROM events WHERE event_id = ?1 AND kind = 'verification.round_closed' AND seq <= ?2
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### Q27 · evidence_page:663

处置：登记到 stmt；缓存并计数。

```sql
SELECT json_extract(payload_json, '$.spec_revision'), json_extract(payload_json, '$.spec_sha256') FROM events WHERE run_id = ?1 AND kind = 'spec.changed' AND seq <= ?2 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)
```


### Q28 · evidence_page:676

处置：这是明确的next-change predecessor解码；不是扫描未来历史。

```sql
SELECT json_extract(payload_json, '$.from') FROM events WHERE run_id = ?1 AND kind = 'spec.changed' AND seq > ?2 ORDER BY seq ASC LIMIT 1
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>?)
```


### Q29 · evidence_page:687

处置：登记到 stmt；缓存并计数。

```sql
SELECT sha256 FROM specs WHERE project_id = ?1 AND revision = ?2
```

```text
SEARCH specs USING INDEX sqlite_autoindex_specs_2 (project_id=? AND revision=?)
```


### Q30 · evidence_page:710

处置：登记到 stmt；缓存并计数。

```sql
SELECT payload_json FROM events WHERE run_id = ?1 AND kind = 'candidate.frozen' AND seq <= ?2 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)
```


### Q31 · evidence_page:723

处置：登记到 stmt；缓存并计数。

```sql
SELECT spec_sha256 FROM candidates WHERE candidate_id = ?1
```

```text
SEARCH candidates USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?)
```


### Q32 · evidence_page:736

处置：索引已有且有界，语义不成立；删除fallback，CurrentCandidateFact。

```sql
SELECT candidate_id, spec_sha256 FROM candidates WHERE run_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1
```

```text
SEARCH candidates USING INDEX candidates_run (run_id=?)
```


### Q33 · evidence_page:747

处置：受736的H==current分支影响，移除回退时一并删除。

```sql
SELECT seq FROM events WHERE event_id = ?1 AND kind = 'candidate.frozen'
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### Q34 · evidence_page:788

处置：登记到 stmt；缓存并计数。

```sql
SELECT seq, event_id, kind, run_id, payload_json FROM events WHERE event_id IN (?1, ?2, ?3, ?4) AND seq <= ?5 ORDER BY seq ASC
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=? AND rowid<?)
USE TEMP B-TREE FOR ORDER BY
```


### Q35 · evidence_page:846

处置：last/first4跨candidate截身份；CandidateRound。

```sql
SELECT seq, payload_json FROM events WHERE run_id = ?1 AND kind = 'verification.round_opened' AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT 4
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
```


### Q36 · evidence_page:874

处置：登记到 stmt；缓存并计数。

```sql
SELECT seq FROM events WHERE run_id = ?1 AND kind = 'candidate.frozen' AND seq > ?2 AND seq <= ?3 ORDER BY seq ASC LIMIT 1
```

```text
SEARCH events USING COVERING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
```


### Q37 · evidence_page:891

处置：旧evidence_candidate按check_id排序；InvalidEvidence新增权威索引。

```sql
SELECT evidence_id FROM evidence WHERE candidate_id = ?1 AND outcome = 'INVALID' ORDER BY rowid ASC LIMIT 1
```

```text
SEARCH evidence USING INDEX evidence_candidate (candidate_id=?)
USE TEMP B-TREE FOR ORDER BY
```


### Q38 · evidence_page:900

处置：与InvalidEvidence成对；两者都计数。

```sql
SELECT seq FROM events WHERE event_id = ?1 AND kind = 'evidence.recorded' AND seq <= ?2
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### Q39 · timeline:157

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
BEGIN
```

```text
(no EQP rows: transaction control)
```


### Q40 · timeline:159

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
COMMIT
```

```text
(no EQP rows: transaction control)
```


### Q41 · ui_task:66

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
BEGIN
```

```text
(no EQP rows: transaction control)
```


### Q42 · ui_task:68

处置：也登记控制语句；EXPLAIN 无访问节点，不断言 SEARCH。

```sql
COMMIT
```

```text
(no EQP rows: transaction control)
```


### Q43 · ui_task:105

处置：load-all、created_seq非event seq、排序全tasks；HistoricalTaskPage/SameSeq + TaskWinnerAtH。

```sql
SELECT task_id, state, role, writer, kind FROM tasks WHERE run_id = ?1 AND created_seq <= ?2 ORDER BY task_id
```

```text
SEARCH tasks USING INDEX tasks_run_state (run_id=?)
USE TEMP B-TREE FOR ORDER BY
```


### Q44 · ui_task:124

处置：loads all retries，join不限制总数；TaskStateAtH。

```sql
SELECT a.attempt_id, a.task_id, a.state, a.started_at FROM attempts a JOIN tasks t USING(task_id) WHERE t.run_id = ?1 AND t.created_seq <= ?2
```

```text
SEARCH t USING INDEX tasks_run_state (run_id=?)
SEARCH a USING INDEX attempts_task (task_id=?)
```


### Q45 · ui_task:153

处置：未来历史replay/跨kind排序无界；TaskStateAtH + TaskWinnerAtH。

```sql
SELECT kind, payload_json FROM events WHERE run_id = ?1 AND seq > ?2 AND seq <= ?3 AND kind IN ( 'attempt.moved', 'attempt.created', 'reconcile.attempt', 'task.implemented', 'task.blocked', 'task.cancelled', 'task.retry_scheduled', 'task.rework', 'task.accepted', 'task.superseded' ) ORDER BY seq DESC
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
USE TEMP B-TREE FOR ORDER BY
```


### Q46 · ui_task:299

处置：JSON task过滤只按seq范围；TaskRework。

```sql
SELECT EXISTS(SELECT 1 FROM events WHERE kind = 'task.rework' AND seq <= ?1 AND json_extract(payload_json, '$.task_id') = ?2)
```

```text
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SEARCH events USING INTEGER PRIMARY KEY (rowid<?)
```


### Q47 · spec_review:205

处置：当前SCAN events且缺H；TaskWorkOf。

```sql
SELECT json_extract(payload_json, '$.review_id'), json_extract(payload_json, '$.spec_revision'), json_extract(payload_json, '$.spec_sha256'), json_extract(payload_json, '$.git_commit') FROM events WHERE kind = ?1 AND json_extract(payload_json, '$.task_id') = ?2 ORDER BY seq LIMIT 1
```

```text
SCAN events
```


### Q48 · commands:899

处置：WatermarkSeek。

```sql
SELECT coalesce(max(seq), 0) FROM events
```

```text
SEARCH events
```


### Q49 · EvidenceFrontier

处置：登记到 stmt；缓存并计数；调用点 evidence_page.rs:214。

```sql
SELECT ev.rowid FROM ( SELECT payload_json FROM events INDEXED BY events_run_kind WHERE run_id IS ?1 AND kind = 'evidence.recorded' AND seq <= ?2 ORDER BY seq DESC LIMIT 1 ) last_event JOIN evidence ev ON ev.evidence_id = json_extract(last_event.payload_json, '$.evidence_id')
```

```text
CO-ROUTINE last_event
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)
SCAN last_event
SEARCH ev USING COVERING INDEX sqlite_autoindex_evidence_1 (evidence_id=?)
```


### Q50 · Watermark

处置：登记到 stmt；缓存并计数；调用点 timeline.rs:169。

```sql
SELECT coalesce((SELECT seq FROM events WHERE seq <= 9223372036854775807 ORDER BY seq DESC LIMIT 1),0)
```

```text
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SEARCH events USING INTEGER PRIMARY KEY (rowid<?)
```


### Q51 · RunExists

处置：登记到 stmt；缓存并计数；调用点 timeline.rs:174。

```sql
SELECT EXISTS(SELECT 1 FROM runs WHERE run_id=?1)
```

```text
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SEARCH runs USING COVERING INDEX sqlite_autoindex_runs_1 (run_id=?)
```


### Q52 · IterationRange

处置：登记到 stmt；缓存并计数；调用点 timeline.rs:299。

```sql
SELECT run_id,close_seq FROM ui_iteration_ranges WHERE generation=?1 AND iteration_key=?2
```

```text
SEARCH ui_iteration_ranges USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?)
```


### Q53 · IterationRun

处置：登记到 stmt；缓存并计数；调用点 timeline.rs:483。

```sql
SELECT run_id FROM ui_iteration_ranges WHERE generation=?1 AND iteration_key=?2 LIMIT 1
```

```text
SEARCH ui_iteration_ranges USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?)
```


### Q54 · LegacyIterationRun

处置：登记到 stmt；缓存并计数；调用点 timeline.rs:491。

```sql
SELECT run_id FROM iterations WHERE iteration_id=?1 LIMIT 1
```

```text
SEARCH iterations USING INDEX sqlite_autoindex_iterations_1 (iteration_id=?)
```


### Q55 · AttemptRun

处置：登记到 stmt；缓存并计数；调用点 timeline.rs:505。

```sql
SELECT t.run_id FROM attempts a JOIN tasks t USING(task_id) WHERE a.attempt_id=?1 LIMIT 1
```

```text
SEARCH a USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?)
SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)
```


### Q56 · IndexStatus

处置：登记到 stmt；缓存并计数；调用点 ui.rs:148 ← input_page.rs:175 / timeline.rs:230。

```sql
SELECT generation,indexed_through,target_watermark,index_ready FROM ui_index_generations WHERE generation <= 9223372036854775807 ORDER BY generation DESC LIMIT 1
```

```text
SEARCH ui_index_generations USING INTEGER PRIMARY KEY (rowid<?)
```


### Q57 · TailKind

处置：登记到 stmt；缓存并计数；调用点 ui.rs:471。

```sql
SELECT seq,payload_json FROM events INDEXED BY events_run_kind WHERE run_id=?1 AND kind=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)
```


### Q58 · TailResumed

处置：登记到 stmt；缓存并计数；调用点 ui.rs:515。

```sql
SELECT seq,payload_json FROM events INDEXED BY events_run_kind WHERE run_id=?1 AND kind='run.resumed' AND seq>?2 AND seq<=?3 ORDER BY seq ASC LIMIT 4
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)
```


### Q59 · TailReconcile

处置：登记到 stmt；缓存并计数；调用点 ui.rs:547。

```sql
SELECT payload_json FROM events INDEXED BY events_run_kind WHERE run_id=?1 AND kind='reconcile.run' AND seq<?2 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)
```


### Q60 · TimelineWindow

处置：登记到 stmt；缓存并计数；调用点 timeline.rs:566。

```sql
SELECT i.seq,i.run_id,i.iteration_key,r.close_seq,i.attempt_id,i.role,i.role_epoch,i.session_id,e.project_id,e.kind,CASE WHEN ((?5 IS NULL OR i.run_id=?5) AND (?6 IS NULL OR i.attempt_id=?6) AND (?7 IS NULL OR i.iteration_key=?7) AND (?8 IS NULL OR i.role=?8) AND (?9 IS NULL OR i.role_epoch=?9 OR e.kind='handoff.prepared') AND (?10 IS NULL OR i.session_id=?10 OR e.kind IN ('handoff.prepared','handoff.delivered','handoff.undelivered','handoff.superseded','session.start')) AND (?11 IS NULL OR (?11='agent' AND (?12 IS NOT 1 OR NOT (i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq>?13))) AND (e.kind IN ('handoff.prepared','handoff.delivered','handoff.superseded','handoff.undelivered','session.start','public.message','public.tool_started','public.tool_completed','public.segment_sealed','public.activity','public.usage','public.gap','adapter.agent_start','adapter.blocked','adapter.degraded','adapter.diagnostic','adapter.error','adapter.item','adapter.prompt_refused','adapter.result','adapter.server_request','adapter.turn','adapter.turn_failed','adapter.ui_data','adapter.ui_request','adapter.unknown_event') OR (e.kind='session.native' AND i.role IS NOT NULL AND i.role_epoch IS NOT NULL) OR (i.attempt_id IS NOT NULL AND (e.kind='public.diagnostic' OR e.kind NOT IN ('spec.changed','spec.index_failed','spec.generated_drift','spec.drafting','spec_review.opened','spec_review.reported','run.created','run.started','run.result','run.incomplete','run.cancel_requested','run.cancelled','run.pause_requested','run.paused','run.resumed','run.waiting','run.blocked','run.blocker_claimed','run.blocker_released','run.control','run.baseline','run.mode_change_pending','run.mode_changed','candidate.frozen','candidate.accepted','candidate.rejected','candidate.stale','candidate.reconcile_failed','candidate.reconcile_recovered','issue.opened','issue.reopened','issue.resolved','issue.consumed_by_rework','issue.observation','decision.applied','decision.rejected','iteration.completed','budget.risk','no_progress','milestone_ready','release_request','candidate_ready','task.accepted','task.blocked','task.cancelled','task.implemented','task.protocol_correction','task.retry_scheduled','task.reverify','task.rework','task.superseded','task.unblocked','task.migrated','task.replaced','attempt.created','attempt.start_refused','attempt.artifacts','attempt.outputs','attempt.workspace','attempt.workspace_start','attempt.tracking','attempt.moved','attempt.inactive','attempt.inactive_cleared','attempt.provider_reset','schedule.round','plan.imported','plan.write_violation','readiness.passed','context.packed','evidence.recorded','effect.started','effect.observed','effect.committed','repair.local','repair.protocol','repair.refusal_cleared','repair.reverify','verification.attempt_started','verification.candidate_ready_for_join','verification.check_refused','verification.confirmations_dropped','verification.failures','verification.failures_abandoned','verification.failures_attached','verification.failures_consumed','verification.handoff_reissued','verification.joined','verification.output_invalid','verification.report','verification.result','verification.round_closed','verification.round_opened','verification.tree_checked','report.rejected','report.stale','task_result.rejected','config.invalid','compat.suite_deferred','compat.suite_opened','compat.suite_started','compat.suite_ended','compat.suite_completed','compat.manifest_unreadable','session.native','team.configured','team.binding_applied','team.binding_blocked','team.binding_change_pending','team.binding_change_withdrawn','team.binding_excluded','team.binding_fallback','team.binding_pending','team.binding_refused','team.binding_unblocked','team.exclusion_skipped','team.session_bound','input.accepted','input.queued','input.moved','input.delivered','message.applied','message.invalid','message.rejected','question.asked','question.answer_accepted','question.answered','need_decision.appended','request.deferred','request.rejected','blocked.withdrawn','pause.withdrawn','outbox.dead_letter','outbox.delivered_late','handoff.prepared','handoff.delivered','handoff.superseded','handoff.undelivered','session.start','public.message','public.tool_started','public.tool_completed','public.segment_sealed','public.activity','public.usage','public.gap','adapter.agent_start','adapter.blocked','adapter.degraded','adapter.diagnostic','adapter.error','adapter.item','adapter.prompt_refused','adapter.result','adapter.server_request','adapter.turn','adapter.turn_failed','adapter.ui_data','adapter.ui_request','adapter.unknown_event','supervisor.allocated','supervisor.available','supervisor.blocked','supervisor.bridge_ignored','supervisor.closed','supervisor.deferred','supervisor.horizon','supervisor.output','supervisor.output_discarded','supervisor.output_disposed','supervisor.output_failed','supervisor.preempt','supervisor.probe','supervisor.rearmed','supervisor.retrigger','supervisor.step_failed','supervisor.superseded','supervisor.turn_failed','supervisor.turn_limit','supervisor.unavailable','supervisor.withdrawn','supervisor.woken','reconcile.attempt','reconcile.completed','reconcile.diagnostic','reconcile.run','reconcile.started','runner.diagnostic','runner.outside','runner.received','runner.refused','runner.unreaped','cancel.diagnostic','cancel.workspace','cancel.native_cancel','cancel.sigterm','cancel.sigkill','cancel.reaped','cancel.lost','cancel.unreaped','integrity_violation','bridge.rejected','registry.turn_auth_ignored','lease.inspected','lease.native_cancel','lease.sigterm','lease.sigkill','lease.reaped','lease.lost_track','lease.cgroup_sigterm','lease.cgroup_sigterm_incomplete','lease.cgroup_kill','lease.cgroup_reaped','lease.cgroup_unreadable','lease.outside_sigterm','lease.outside_sigkill','lease.outside_reaped','lease.outside_unreadable','runner.inspected','runner.native_cancel','runner.sigterm','runner.sigkill','runner.reaped','runner.lost_track','runner.cgroup_sigterm','runner.cgroup_sigterm_incomplete','runner.cgroup_kill','runner.cgroup_reaped','runner.cgroup_unreadable','runner.outside_sigterm','runner.outside_sigkill','runner.outside_reaped','runner.outside_unreadable','spec.open_questions','spec_review.waiting','spec_review.ended','spec_review.dispatch_refused','spec.proposed','spec.regenerated','spec.rejected','spec.draft_requested','spec.draft_dispatched','spec.draft_start_refused','spec.draft_completed','spec.draft_note','spec.draft_rejected','spec.draft_unchanged','spec.task_replacements_opened','spec.task_replacements_consumed','run.transitioned','run.baseline_tests','run.baseline_process','run.baseline_process_ended','resource.pinned','resource.drift','templates.instantiated','input.applied','input.rejected','input.reserved','input.released','outbox.rejected','request.routed','consult.request','discussion.opinion','discussion.conclusion','task.consult','task.consult_finished','task.consult_recovered','progress.observed','progress.reset','report.native_sessions','commander.workdir','plan.write_observation_failed','need_decision','public.diagnostic'))))) OR (?11='iteration' AND (?12 IS NOT 1 OR NOT (i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq>?13))) AND i.run_id IS NOT NULL AND (e.kind IN ('candidate.frozen','candidate.accepted','candidate.rejected','candidate.stale','candidate.reconcile_failed','candidate.reconcile_recovered','issue.opened','issue.reopened','issue.resolved','issue.consumed_by_rework','issue.observation','decision.applied','decision.rejected','iteration.completed','budget.risk','no_progress','milestone_ready','release_request','candidate_ready','task.accepted','task.blocked','task.cancelled','task.implemented','task.protocol_correction','task.retry_scheduled','task.reverify','task.rework','task.superseded','task.unblocked','task.migrated','task.replaced','attempt.created','attempt.start_refused','attempt.artifacts','attempt.outputs','attempt.workspace','attempt.workspace_start','attempt.tracking','attempt.moved','attempt.inactive','attempt.inactive_cleared','attempt.provider_reset','schedule.round','plan.imported','plan.write_violation','readiness.passed','context.packed','evidence.recorded','effect.started','effect.observed','effect.committed','repair.local','repair.protocol','repair.refusal_cleared','repair.reverify','verification.attempt_started','verification.candidate_ready_for_join','verification.check_refused','verification.confirmations_dropped','verification.failures','verification.failures_abandoned','verification.failures_attached','verification.failures_consumed','verification.handoff_reissued','verification.joined','verification.output_invalid','verification.report','verification.result','verification.round_closed','verification.round_opened','verification.tree_checked','report.rejected','report.stale','task_result.rejected','compat.suite_deferred','compat.suite_opened','compat.suite_started','compat.suite_ended','compat.suite_completed','compat.manifest_unreadable','input.accepted','input.queued','input.moved','input.delivered','message.applied','message.invalid','message.rejected','question.asked','question.answer_accepted','question.answered','need_decision.appended','request.deferred','request.rejected','blocked.withdrawn','pause.withdrawn','outbox.dead_letter','outbox.delivered_late','handoff.prepared','handoff.delivered','handoff.superseded','handoff.undelivered','session.start','supervisor.allocated','supervisor.available','supervisor.blocked','supervisor.bridge_ignored','supervisor.closed','supervisor.deferred','supervisor.horizon','supervisor.output','supervisor.output_discarded','supervisor.output_disposed','supervisor.output_failed','supervisor.preempt','supervisor.probe','supervisor.rearmed','supervisor.retrigger','supervisor.step_failed','supervisor.superseded','supervisor.turn_failed','supervisor.turn_limit','supervisor.unavailable','supervisor.withdrawn','supervisor.woken','reconcile.attempt','reconcile.completed','reconcile.diagnostic','reconcile.run','reconcile.started','runner.diagnostic','runner.outside','runner.received','runner.refused','runner.unreaped','cancel.diagnostic','cancel.workspace','cancel.native_cancel','cancel.sigterm','cancel.sigkill','cancel.reaped','cancel.lost','cancel.unreaped','integrity_violation','bridge.rejected','registry.turn_auth_ignored','lease.inspected','lease.native_cancel','lease.sigterm','lease.sigkill','lease.reaped','lease.lost_track','lease.cgroup_sigterm','lease.cgroup_sigterm_incomplete','lease.cgroup_kill','lease.cgroup_reaped','lease.cgroup_unreadable','lease.outside_sigterm','lease.outside_sigkill','lease.outside_reaped','lease.outside_unreadable','runner.inspected','runner.native_cancel','runner.sigterm','runner.sigkill','runner.reaped','runner.lost_track','runner.cgroup_sigterm','runner.cgroup_sigterm_incomplete','runner.cgroup_kill','runner.cgroup_reaped','runner.cgroup_unreadable','runner.outside_sigterm','runner.outside_sigkill','runner.outside_reaped','runner.outside_unreadable','input.applied','input.rejected','input.reserved','input.released','outbox.rejected','request.routed','consult.request','discussion.opinion','discussion.conclusion','task.consult','task.consult_finished','task.consult_recovered','progress.observed','progress.reset','report.native_sessions','commander.workdir','plan.write_observation_failed','need_decision') OR e.kind='public.diagnostic' OR e.kind NOT IN ('spec.changed','spec.index_failed','spec.generated_drift','spec.drafting','spec_review.opened','spec_review.reported','run.created','run.started','run.result','run.incomplete','run.cancel_requested','run.cancelled','run.pause_requested','run.paused','run.resumed','run.waiting','run.blocked','run.blocker_claimed','run.blocker_released','run.control','run.baseline','run.mode_change_pending','run.mode_changed','candidate.frozen','candidate.accepted','candidate.rejected','candidate.stale','candidate.reconcile_failed','candidate.reconcile_recovered','issue.opened','issue.reopened','issue.resolved','issue.consumed_by_rework','issue.observation','decision.applied','decision.rejected','iteration.completed','budget.risk','no_progress','milestone_ready','release_request','candidate_ready','task.accepted','task.blocked','task.cancelled','task.implemented','task.protocol_correction','task.retry_scheduled','task.reverify','task.rework','task.superseded','task.unblocked','task.migrated','task.replaced','attempt.created','attempt.start_refused','attempt.artifacts','attempt.outputs','attempt.workspace','attempt.workspace_start','attempt.tracking','attempt.moved','attempt.inactive','attempt.inactive_cleared','attempt.provider_reset','schedule.round','plan.imported','plan.write_violation','readiness.passed','context.packed','evidence.recorded','effect.started','effect.observed','effect.committed','repair.local','repair.protocol','repair.refusal_cleared','repair.reverify','verification.attempt_started','verification.candidate_ready_for_join','verification.check_refused','verification.confirmations_dropped','verification.failures','verification.failures_abandoned','verification.failures_attached','verification.failures_consumed','verification.handoff_reissued','verification.joined','verification.output_invalid','verification.report','verification.result','verification.round_closed','verification.round_opened','verification.tree_checked','report.rejected','report.stale','task_result.rejected','config.invalid','compat.suite_deferred','compat.suite_opened','compat.suite_started','compat.suite_ended','compat.suite_completed','compat.manifest_unreadable','session.native','team.configured','team.binding_applied','team.binding_blocked','team.binding_change_pending','team.binding_change_withdrawn','team.binding_excluded','team.binding_fallback','team.binding_pending','team.binding_refused','team.binding_unblocked','team.exclusion_skipped','team.session_bound','input.accepted','input.queued','input.moved','input.delivered','message.applied','message.invalid','message.rejected','question.asked','question.answer_accepted','question.answered','need_decision.appended','request.deferred','request.rejected','blocked.withdrawn','pause.withdrawn','outbox.dead_letter','outbox.delivered_late','handoff.prepared','handoff.delivered','handoff.superseded','handoff.undelivered','session.start','public.message','public.tool_started','public.tool_completed','public.segment_sealed','public.activity','public.usage','public.gap','adapter.agent_start','adapter.blocked','adapter.degraded','adapter.diagnostic','adapter.error','adapter.item','adapter.prompt_refused','adapter.result','adapter.server_request','adapter.turn','adapter.turn_failed','adapter.ui_data','adapter.ui_request','adapter.unknown_event','supervisor.allocated','supervisor.available','supervisor.blocked','supervisor.bridge_ignored','supervisor.closed','supervisor.deferred','supervisor.horizon','supervisor.output','supervisor.output_discarded','supervisor.output_disposed','supervisor.output_failed','supervisor.preempt','supervisor.probe','supervisor.rearmed','supervisor.retrigger','supervisor.step_failed','supervisor.superseded','supervisor.turn_failed','supervisor.turn_limit','supervisor.unavailable','supervisor.withdrawn','supervisor.woken','reconcile.attempt','reconcile.completed','reconcile.diagnostic','reconcile.run','reconcile.started','runner.diagnostic','runner.outside','runner.received','runner.refused','runner.unreaped','cancel.diagnostic','cancel.workspace','cancel.native_cancel','cancel.sigterm','cancel.sigkill','cancel.reaped','cancel.lost','cancel.unreaped','integrity_violation','bridge.rejected','registry.turn_auth_ignored','lease.inspected','lease.native_cancel','lease.sigterm','lease.sigkill','lease.reaped','lease.lost_track','lease.cgroup_sigterm','lease.cgroup_sigterm_incomplete','lease.cgroup_kill','lease.cgroup_reaped','lease.cgroup_unreadable','lease.outside_sigterm','lease.outside_sigkill','lease.outside_reaped','lease.outside_unreadable','runner.inspected','runner.native_cancel','runner.sigterm','runner.sigkill','runner.reaped','runner.lost_track','runner.cgroup_sigterm','runner.cgroup_sigterm_incomplete','runner.cgroup_kill','runner.cgroup_reaped','runner.cgroup_unreadable','runner.outside_sigterm','runner.outside_sigkill','runner.outside_reaped','runner.outside_unreadable','spec.open_questions','spec_review.waiting','spec_review.ended','spec_review.dispatch_refused','spec.proposed','spec.regenerated','spec.rejected','spec.draft_requested','spec.draft_dispatched','spec.draft_start_refused','spec.draft_completed','spec.draft_note','spec.draft_rejected','spec.draft_unchanged','spec.task_replacements_opened','spec.task_replacements_consumed','run.transitioned','run.baseline_tests','run.baseline_process','run.baseline_process_ended','resource.pinned','resource.drift','templates.instantiated','input.applied','input.rejected','input.reserved','input.released','outbox.rejected','request.routed','consult.request','discussion.opinion','discussion.conclusion','task.consult','task.consult_finished','task.consult_recovered','progress.observed','progress.reset','report.native_sessions','commander.workdir','plan.write_observation_failed','need_decision','public.diagnostic'))) OR (?11='project' AND (e.kind IN ('spec.changed','spec.index_failed','spec.generated_drift','spec.drafting','spec_review.opened','spec_review.reported','run.created','run.started','run.result','run.incomplete','run.cancel_requested','run.cancelled','run.pause_requested','run.paused','run.resumed','run.waiting','run.blocked','run.blocker_claimed','run.blocker_released','run.control','run.baseline','run.mode_change_pending','run.mode_changed','candidate.frozen','candidate.accepted','candidate.rejected','candidate.stale','candidate.reconcile_failed','candidate.reconcile_recovered','issue.opened','issue.reopened','issue.resolved','issue.consumed_by_rework','issue.observation','decision.applied','decision.rejected','iteration.completed','budget.risk','no_progress','milestone_ready','release_request','config.invalid','compat.suite_deferred','compat.suite_opened','compat.suite_started','compat.suite_ended','compat.suite_completed','compat.manifest_unreadable','team.configured','team.binding_applied','team.binding_blocked','team.binding_change_pending','team.binding_change_withdrawn','team.binding_excluded','team.binding_fallback','team.binding_pending','team.binding_refused','team.binding_unblocked','team.exclusion_skipped','team.session_bound','spec.open_questions','spec_review.waiting','spec_review.ended','spec_review.dispatch_refused','spec.proposed','spec.regenerated','spec.rejected','spec.draft_requested','spec.draft_dispatched','spec.draft_start_refused','spec.draft_completed','spec.draft_note','spec.draft_rejected','spec.draft_unchanged','spec.task_replacements_opened','spec.task_replacements_consumed','run.transitioned','run.baseline_tests','run.baseline_process','run.baseline_process_ended','resource.pinned','resource.drift','templates.instantiated') OR (e.kind='session.native' AND (i.role IS NULL OR i.role_epoch IS NULL)) OR (i.run_id IS NULL AND e.kind IN ('candidate_ready','task.accepted','task.blocked','task.cancelled','task.implemented','task.protocol_correction','task.retry_scheduled','task.reverify','task.rework','task.superseded','task.unblocked','task.migrated','task.replaced','attempt.created','attempt.start_refused','attempt.artifacts','attempt.outputs','attempt.workspace','attempt.workspace_start','attempt.tracking','attempt.moved','attempt.inactive','attempt.inactive_cleared','attempt.provider_reset','schedule.round','plan.imported','plan.write_violation','readiness.passed','context.packed','evidence.recorded','effect.started','effect.observed','effect.committed','repair.local','repair.protocol','repair.refusal_cleared','repair.reverify','verification.attempt_started','verification.candidate_ready_for_join','verification.check_refused','verification.confirmations_dropped','verification.failures','verification.failures_abandoned','verification.failures_attached','verification.failures_consumed','verification.handoff_reissued','verification.joined','verification.output_invalid','verification.report','verification.result','verification.round_closed','verification.round_opened','verification.tree_checked','report.rejected','report.stale','task_result.rejected','input.accepted','input.queued','input.moved','input.delivered','message.applied','message.invalid','message.rejected','question.asked','question.answer_accepted','question.answered','need_decision.appended','request.deferred','request.rejected','blocked.withdrawn','pause.withdrawn','outbox.dead_letter','outbox.delivered_late','supervisor.allocated','supervisor.available','supervisor.blocked','supervisor.bridge_ignored','supervisor.closed','supervisor.deferred','supervisor.horizon','supervisor.output','supervisor.output_discarded','supervisor.output_disposed','supervisor.output_failed','supervisor.preempt','supervisor.probe','supervisor.rearmed','supervisor.retrigger','supervisor.step_failed','supervisor.superseded','supervisor.turn_failed','supervisor.turn_limit','supervisor.unavailable','supervisor.withdrawn','supervisor.woken','reconcile.attempt','reconcile.completed','reconcile.diagnostic','reconcile.run','reconcile.started','runner.diagnostic','runner.outside','runner.received','runner.refused','runner.unreaped','cancel.diagnostic','cancel.workspace','cancel.native_cancel','cancel.sigterm','cancel.sigkill','cancel.reaped','cancel.lost','cancel.unreaped','integrity_violation','bridge.rejected','registry.turn_auth_ignored','lease.inspected','lease.native_cancel','lease.sigterm','lease.sigkill','lease.reaped','lease.lost_track','lease.cgroup_sigterm','lease.cgroup_sigterm_incomplete','lease.cgroup_kill','lease.cgroup_reaped','lease.cgroup_unreadable','lease.outside_sigterm','lease.outside_sigkill','lease.outside_reaped','lease.outside_unreadable','runner.inspected','runner.native_cancel','runner.sigterm','runner.sigkill','runner.reaped','runner.lost_track','runner.cgroup_sigterm','runner.cgroup_sigterm_incomplete','runner.cgroup_kill','runner.cgroup_reaped','runner.cgroup_unreadable','runner.outside_sigterm','runner.outside_sigkill','runner.outside_reaped','runner.outside_unreadable','input.applied','input.rejected','input.reserved','input.released','outbox.rejected','request.routed','consult.request','discussion.opinion','discussion.conclusion','task.consult','task.consult_finished','task.consult_recovered','progress.observed','progress.reset','report.native_sessions','commander.workdir','plan.write_observation_failed','need_decision')) OR e.kind='public.diagnostic' OR e.kind NOT IN ('spec.changed','spec.index_failed','spec.generated_drift','spec.drafting','spec_review.opened','spec_review.reported','run.created','run.started','run.result','run.incomplete','run.cancel_requested','run.cancelled','run.pause_requested','run.paused','run.resumed','run.waiting','run.blocked','run.blocker_claimed','run.blocker_released','run.control','run.baseline','run.mode_change_pending','run.mode_changed','candidate.frozen','candidate.accepted','candidate.rejected','candidate.stale','candidate.reconcile_failed','candidate.reconcile_recovered','issue.opened','issue.reopened','issue.resolved','issue.consumed_by_rework','issue.observation','decision.applied','decision.rejected','iteration.completed','budget.risk','no_progress','milestone_ready','release_request','candidate_ready','task.accepted','task.blocked','task.cancelled','task.implemented','task.protocol_correction','task.retry_scheduled','task.reverify','task.rework','task.superseded','task.unblocked','task.migrated','task.replaced','attempt.created','attempt.start_refused','attempt.artifacts','attempt.outputs','attempt.workspace','attempt.workspace_start','attempt.tracking','attempt.moved','attempt.inactive','attempt.inactive_cleared','attempt.provider_reset','schedule.round','plan.imported','plan.write_violation','readiness.passed','context.packed','evidence.recorded','effect.started','effect.observed','effect.committed','repair.local','repair.protocol','repair.refusal_cleared','repair.reverify','verification.attempt_started','verification.candidate_ready_for_join','verification.check_refused','verification.confirmations_dropped','verification.failures','verification.failures_abandoned','verification.failures_attached','verification.failures_consumed','verification.handoff_reissued','verification.joined','verification.output_invalid','verification.report','verification.result','verification.round_closed','verification.round_opened','verification.tree_checked','report.rejected','report.stale','task_result.rejected','config.invalid','compat.suite_deferred','compat.suite_opened','compat.suite_started','compat.suite_ended','compat.suite_completed','compat.manifest_unreadable','session.native','team.configured','team.binding_applied','team.binding_blocked','team.binding_change_pending','team.binding_change_withdrawn','team.binding_excluded','team.binding_fallback','team.binding_pending','team.binding_refused','team.binding_unblocked','team.exclusion_skipped','team.session_bound','input.accepted','input.queued','input.moved','input.delivered','message.applied','message.invalid','message.rejected','question.asked','question.answer_accepted','question.answered','need_decision.appended','request.deferred','request.rejected','blocked.withdrawn','pause.withdrawn','outbox.dead_letter','outbox.delivered_late','handoff.prepared','handoff.delivered','handoff.superseded','handoff.undelivered','session.start','public.message','public.tool_started','public.tool_completed','public.segment_sealed','public.activity','public.usage','public.gap','adapter.agent_start','adapter.blocked','adapter.degraded','adapter.diagnostic','adapter.error','adapter.item','adapter.prompt_refused','adapter.result','adapter.server_request','adapter.turn','adapter.turn_failed','adapter.ui_data','adapter.ui_request','adapter.unknown_event','supervisor.allocated','supervisor.available','supervisor.blocked','supervisor.bridge_ignored','supervisor.closed','supervisor.deferred','supervisor.horizon','supervisor.output','supervisor.output_discarded','supervisor.output_disposed','supervisor.output_failed','supervisor.preempt','supervisor.probe','supervisor.rearmed','supervisor.retrigger','supervisor.step_failed','supervisor.superseded','supervisor.turn_failed','supervisor.turn_limit','supervisor.unavailable','supervisor.withdrawn','supervisor.woken','reconcile.attempt','reconcile.completed','reconcile.diagnostic','reconcile.run','reconcile.started','runner.diagnostic','runner.outside','runner.received','runner.refused','runner.unreaped','cancel.diagnostic','cancel.workspace','cancel.native_cancel','cancel.sigterm','cancel.sigkill','cancel.reaped','cancel.lost','cancel.unreaped','integrity_violation','bridge.rejected','registry.turn_auth_ignored','lease.inspected','lease.native_cancel','lease.sigterm','lease.sigkill','lease.reaped','lease.lost_track','lease.cgroup_sigterm','lease.cgroup_sigterm_incomplete','lease.cgroup_kill','lease.cgroup_reaped','lease.cgroup_unreadable','lease.outside_sigterm','lease.outside_sigkill','lease.outside_reaped','lease.outside_unreadable','runner.inspected','runner.native_cancel','runner.sigterm','runner.sigkill','runner.reaped','runner.lost_track','runner.cgroup_sigterm','runner.cgroup_sigterm_incomplete','runner.cgroup_kill','runner.cgroup_reaped','runner.cgroup_unreadable','runner.outside_sigterm','runner.outside_sigkill','runner.outside_reaped','runner.outside_unreadable','spec.open_questions','spec_review.waiting','spec_review.ended','spec_review.dispatch_refused','spec.proposed','spec.regenerated','spec.rejected','spec.draft_requested','spec.draft_dispatched','spec.draft_start_refused','spec.draft_completed','spec.draft_note','spec.draft_rejected','spec.draft_unchanged','spec.task_replacements_opened','spec.task_replacements_consumed','run.transitioned','run.baseline_tests','run.baseline_process','run.baseline_process_ended','resource.pinned','resource.drift','templates.instantiated','input.applied','input.rejected','input.reserved','input.released','outbox.rejected','request.routed','consult.request','discussion.opinion','discussion.conclusion','task.consult','task.consult_finished','task.consult_recovered','progress.observed','progress.reset','report.native_sessions','commander.workdir','plan.write_observation_failed','need_decision','public.diagnostic') OR (?12 IS NOT 0 AND i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq>?13)))))) THEN e.payload_json ELSE NULL END FROM ui_event_index i INDEXED BY sqlite_autoindex_ui_event_index_1 JOIN events e ON e.seq=i.seq LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key WHERE i.generation=?1 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq LIMIT ?14
```

```text
SEARCH i USING INDEX sqlite_autoindex_ui_event_index_1 (generation=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN
```


<!-- CR044_END_REGISTER -->

## 附录 B：新增/替换语句、索引与实测计划

<!-- CR044_GENERATED_PROPOSALS -->

未改变的input/task/history/INVALID SQL及其计划复用c55b0104；winner四变体复用revision 2。Revision 3只重测AcceptanceForEvidence（含空/其它边界）、ServingGeneration、BuildStatus、PendingRunPage及删除phase后的TaskHeadGet；测量来源见§6。旧组generation=1/H=2001或32001；winner历史组generation=2/H=1002或16002；新component的实际参数保存在cr044rev3-component.json，不把实验上界照抄为路由可接受的未来H。

| ID | 替换旧执行点 | 指定索引 | 上限 | N / 16N VM steps |
|---|---|---|---|---|
| InputEarlierBirth | input_page:439 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InputQueued | input_page:609 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InputPublic | input_page:661 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InputRejected | input_page:725 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InputReserved | input_page:789, input_page:803, input_page:1029 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InputReleased | input_page:789, input_page:803, input_page:1029 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InputReservedOldH | 辅助/边界变体 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InputAbsent | 辅助/边界变体 | `ui_events_input_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 22 / 22 |
| CandidateRound | evidence_page:846 | `ui_events_candidate_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| TaskRework | ui_task:299 | `ui_events_task_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| TaskWorkOf | spec_review:205 | `ui_events_task_kind_h` | exact identity + kind; lower < seq <= H; k=1 | 31 / 31 |
| InvalidEvidence | evidence_page:891 | `evidence_candidate_outcome` | candidate_id,outcome; k=1 then InvalidEventAtH | 17 / 17 |
| InvalidEventAtH | evidence_page:900 | `sqlite_autoindex_events_1` | unique event_id; <=H; k=1 | 15 / 15 |
| InvalidEventCurrentH | 辅助/边界变体 | `sqlite_autoindex_events_1` | unique event_id; current H; k=1 | 19 / 19 |
| EvidencePublishedAtH | evidence_page:618 | `sqlite_autoindex_ui_evidence_publications_1` | exact evidence publication membership; seq<=H; k=1; no round number guesses | 20 / 20 |
| HistoricalTaskPage | ui_task:105 | `ui_task_birth_h` | generation/run/birth identity stream; seek window k<=500; first task birth only | 114 / 114 |
| HistoricalTaskSameSeq | ui_task:105 | `ui_task_birth_h` | deep resume inside a multi-task event: exact seq + task_id seek; k<=500 | 117 / 117 |
| HistoricalTaskDeep | 辅助/边界变体 | `ui_task_birth_h` | deep page after 700 event identities; k=16 | 114 / 114 |
| TaskStateAtH | ui_task:124, ui_task:153 | `sqlite_autoindex_ui_task_facts_1` | one task; materialized historical running-attempt summary; k=1 | 27 / 27 |
| TaskStateOldH | 辅助/边界变体 | `sqlite_autoindex_ui_task_facts_1` | fixed old H; later facts do not add query work | 27 / 27 |
| TaskWinnerAtH | ui_task:105, ui_task:124, ui_task:153 | `sqlite_autoindex_ui_run_winner_facts_1` | one run; historical argmax snapshot; k=1 including explicit null winner | 21 / 21 |
| TaskWinnerOldH | 辅助/边界变体 | `sqlite_autoindex_ui_run_winner_facts_1` | one run at fixed old H; k=1 | 21 / 21 |
| TaskHeadWinner | 辅助/边界变体 | `ui_task_head_rank` | writer/backfill only; current generation frontier; k=1 | 17 / 17 |
| TaskHeadGet | writer/backfill | `sqlite_autoindex_ui_task_heads_1` | exact key，phase已删，k=1 | 18 / 18 |
| AttemptHeadGet | 辅助/边界变体 | `sqlite_autoindex_ui_attempt_heads_1` | writer/backfill exact key; k=1 | 17 / 17 |
| RunningAttemptSummary | 辅助/边界变体 | `ui_attempt_head_task` | writer/backfill; 0/1/>=2 is complete multiplicity classification; no best among truncated rows | 22 / 22 |
| ImmutableTaskMeta | 辅助/边界变体 | `sqlite_autoindex_tasks_1` | immutable metadata by exact task_id | 17 / 17 |
| AttemptStartSource | 辅助/边界变体 | `sqlite_autoindex_attempts_1` | shared live/backfill reducer only; immutable started_at under Store write-once invariant | 13 / 13 |
| CurrentCandidateFact | evidence_page:736, evidence_page:747 | `events_run_kind` | no mutable/no-fact fallback; k=1; absent fact means absent at H | 15 / 15 |
| WatermarkSeek | input_page:119, evidence_page:142, commands:899；backfill末批写后W（301） | `INTEGER PRIMARY KEY` | max/min optimization made explicit; k=1 | 18 / 18 |
| TaskWinnerProjectScope | 辅助/边界变体 | `sqlite_autoindex_ui_run_winner_facts_1` | generation/run 等值、seq≤H；k=1，含NULL | 21 / 21 |
| TaskWinnerOtherRun | 辅助/边界变体 | `sqlite_autoindex_ui_run_winner_facts_1` | generation/run 等值、seq≤H；k=1，含NULL | 21 / 21 |
| AcceptanceForEvidence | Q23，原输出 | `acceptance_results_evidence` | evidence_id；C=1，≤完整AC(spec)，本次246 | 6165 / 6165 |
| AcceptanceAbsent / Other | 同一SQL边界 | 同上 | 无/另一evidence | 16 / 16；41 / 41 |
| ServingGeneration | Q56读者替换；live writer路由复用（402） | `ui_one_active_generation` | active唯一，ready/access4校验，≤1 | 20 / 20 |
| BuildStatus | Q56内部worker替换 | `INTEGER PRIMARY KEY` | 最新代，含pending key，1 | 18 / 18 |
| PendingRunPage | writer/backfill | `sqlite_autoindex_ui_pending_runs_1` | generation/source_seq等值，run_id键>cursor，k=5 | 39 / 39 |

### InputEarlierBirth

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq ASC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InputQueued

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq ASC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InputPublic

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq ASC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InputRejected

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq DESC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InputReserved

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq DESC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InputReleased

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq DESC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InputReservedOldH

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq DESC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InputAbsent

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_input_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.input_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq DESC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_input_kind_h (generation=? AND input_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### CandidateRound

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_candidate_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.candidate_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq ASC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_candidate_kind_h (generation=? AND candidate_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### TaskRework

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_task_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.task_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq DESC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_task_kind_h (generation=? AND task_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### TaskWorkOf

```sql
SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_task_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.task_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq ASC LIMIT 1
```

```text
SEARCH i USING COVERING INDEX ui_events_task_kind_h (generation=? AND task_id=? AND kind=? AND seq>? AND seq<?)
SEARCH e USING INTEGER PRIMARY KEY (rowid=?)
```


### InvalidEvidence

```sql
SELECT evidence_id FROM evidence INDEXED BY evidence_candidate_outcome WHERE candidate_id=?1 AND outcome='INVALID' ORDER BY rowid ASC LIMIT 1
```

```text
SEARCH evidence USING INDEX evidence_candidate_outcome (candidate_id=? AND outcome=?)
```


### InvalidEventAtH

```sql
SELECT seq FROM events WHERE event_id=?1 AND kind='evidence.recorded' AND seq<=?2
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### InvalidEventCurrentH

```sql
SELECT seq FROM events WHERE event_id=?1 AND kind='evidence.recorded' AND seq<=?2
```

```text
SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)
```


### EvidencePublishedAtH

```sql
SELECT seq FROM ui_evidence_publications WHERE generation=?1 AND evidence_id=?2 AND seq<=?3 ORDER BY seq ASC LIMIT 1
```

```text
SEARCH ui_evidence_publications USING COVERING INDEX sqlite_autoindex_ui_evidence_publications_1 (generation=? AND evidence_id=? AND seq<?)
```


### HistoricalTaskPage

```sql
SELECT seq,task_id FROM ui_task_facts INDEXED BY ui_task_birth_h WHERE generation=?1 AND run_id=?2 AND birth=1 AND seq>?3 AND seq<=?4 ORDER BY seq,task_id LIMIT ?5
```

```text
SEARCH ui_task_facts USING COVERING INDEX ui_task_birth_h (generation=? AND run_id=? AND birth=? AND seq>? AND seq<?)
```


### HistoricalTaskSameSeq

```sql
SELECT seq,task_id FROM ui_task_facts INDEXED BY ui_task_birth_h WHERE generation=?1 AND run_id=?2 AND birth=1 AND seq=?3 AND task_id>?4 AND seq<=?5 ORDER BY task_id LIMIT ?6
```

```text
SEARCH ui_task_facts USING COVERING INDEX ui_task_birth_h (generation=? AND run_id=? AND birth=? AND seq=? AND task_id>?)
```


### HistoricalTaskDeep

```sql
SELECT seq,task_id FROM ui_task_facts INDEXED BY ui_task_birth_h WHERE generation=?1 AND run_id=?2 AND birth=1 AND seq>?3 AND seq<=?4 ORDER BY seq,task_id LIMIT ?5
```

```text
SEARCH ui_task_facts USING COVERING INDEX ui_task_birth_h (generation=? AND run_id=? AND birth=? AND seq>? AND seq<?)
```


### TaskStateAtH

```sql
SELECT task_id,state,running_count,running_attempt_id,rank_known,started_sec,started_ns FROM ui_task_facts WHERE generation=?1 AND task_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_task_facts USING INDEX sqlite_autoindex_ui_task_facts_1 (generation=? AND task_id=? AND seq<?)
```


### TaskStateOldH

```sql
SELECT task_id,state,running_count,running_attempt_id,rank_known,started_sec,started_ns FROM ui_task_facts WHERE generation=?1 AND task_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_task_facts USING INDEX sqlite_autoindex_ui_task_facts_1 (generation=? AND task_id=? AND seq<?)
```


### TaskWinnerAtH

```sql
SELECT task_id FROM ui_run_winner_facts WHERE generation=?1 AND run_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_run_winner_facts USING INDEX sqlite_autoindex_ui_run_winner_facts_1 (generation=? AND run_id=? AND seq<?)
```

### TaskWinnerOldH

```sql
SELECT task_id FROM ui_run_winner_facts WHERE generation=?1 AND run_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_run_winner_facts USING INDEX sqlite_autoindex_ui_run_winner_facts_1 (generation=? AND run_id=? AND seq<?)
```

### TaskWinnerProjectScope

```sql
SELECT task_id FROM ui_run_winner_facts WHERE generation=?1 AND run_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_run_winner_facts USING INDEX sqlite_autoindex_ui_run_winner_facts_1 (generation=? AND run_id=? AND seq<?)
```

### TaskWinnerOtherRun

```sql
SELECT task_id FROM ui_run_winner_facts WHERE generation=?1 AND run_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_run_winner_facts USING INDEX sqlite_autoindex_ui_run_winner_facts_1 (generation=? AND run_id=? AND seq<?)
```

### TaskHeadWinner

```sql
SELECT task_id FROM ui_task_heads INDEXED BY ui_task_head_rank WHERE generation=?1 AND run_id=?2 AND state='RUNNING' ORDER BY known DESC,started_sec DESC,started_ns DESC,task_id LIMIT 1
```

```text
SEARCH ui_task_heads USING COVERING INDEX ui_task_head_rank (generation=? AND run_id=? AND state=?)
```


### TaskHeadGet

```sql
SELECT state,known,started_sec,started_ns FROM ui_task_heads WHERE generation=?1 AND task_id=?2
```

```text
SEARCH ui_task_heads USING INDEX sqlite_autoindex_ui_task_heads_1 (generation=? AND task_id=?)
```


### AttemptHeadGet

```sql
SELECT task_id,state,started_at FROM ui_attempt_heads WHERE generation=?1 AND attempt_id=?2
```

```text
SEARCH ui_attempt_heads USING INDEX sqlite_autoindex_ui_attempt_heads_1 (generation=? AND attempt_id=?)
```


### RunningAttemptSummary

```sql
SELECT attempt_id,started_at FROM ui_attempt_heads INDEXED BY ui_attempt_head_task WHERE generation=?1 AND task_id=?2 AND state='RUNNING' ORDER BY attempt_id LIMIT 2
```

```text
SEARCH ui_attempt_heads USING INDEX ui_attempt_head_task (generation=? AND task_id=? AND state=?)
```


### ImmutableTaskMeta

```sql
SELECT run_id,role,writer,kind,created_seq FROM tasks WHERE task_id=?1
```

```text
SEARCH tasks USING INDEX sqlite_autoindex_tasks_1 (task_id=?)
```


### AttemptStartSource

```sql
SELECT started_at FROM attempts WHERE attempt_id=?1
```

```text
SEARCH attempts USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?)
```


### CurrentCandidateFact

```sql
SELECT payload_json FROM events INDEXED BY events_run_kind WHERE run_id=?1 AND kind='candidate.frozen' AND seq<=?2 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)
```


### WatermarkSeek

读者与backfill writer复用同一StmtId。301的Ready参数只取批内最后一次可能追加events的写入之后、同事务执行本查询的W；不复用批开始快照。

```sql
SELECT coalesce((SELECT seq FROM events WHERE seq<=9223372036854775807 ORDER BY seq DESC LIMIT 1),0)
```

```text
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SEARCH events USING INTEGER PRIMARY KEY (rowid<?)
```


### AcceptanceForEvidence

原Q23列/顺序不变；只固定原索引，保持其它读者和生产者。完整结果上界见§3.3。

```sql
SELECT ar.ac_id,CASE WHEN json_valid(ac.body) THEN json_extract(ac.body,'$.test_id') END,ar.spec_id,s.revision,ar.status,ar.reason FROM acceptance_results ar INDEXED BY acceptance_results_evidence JOIN specs s ON s.spec_id=ar.spec_id LEFT JOIN acceptance_criteria ac ON ac.ac_id=ar.ac_id AND ac.spec_id=ar.spec_id WHERE ar.evidence_id=?1 ORDER BY ar.rowid
```

```text
SEARCH ar USING INDEX acceptance_results_evidence (evidence_id=?)
SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?)
SEARCH ac USING INDEX sqlite_autoindex_acceptance_criteria_1 (ac_id=? AND spec_id=?) LEFT-JOIN
```

### ServingGeneration

读者与live writer路由共用此已登记StmtId（402）；live调用方为ui::inserted在事件事务内选代，不能另写未登记SQL或使用BuildStatus。unique active索引至多一行，版本/ready是该行残余校验，不扫描旧代。

```sql
SELECT generation,indexed_through,target_watermark,index_ready FROM ui_index_generations INDEXED BY ui_one_active_generation WHERE active=1 AND index_ready=1 AND access_version=4
```

```text
SEARCH ui_index_generations USING INDEX ui_one_active_generation (active=?)
```

### BuildStatus

内部UiIndexStatus/Host使用最新代的真实子断点，不能用ServingGeneration代替进度。pending_key是版本化canonical JSON（稳定字段序、无多余空白、统一转义）；新键只经统一编码器一次生成。CAS旧值必须原样回传BuildStatus返回的TEXT字节，不解析再序列化；语义相同但字节不同仍应0行并回滚（402）。

```sql
SELECT generation,indexed_through,target_watermark,index_ready,access_version,pending_seq,pending_key FROM ui_index_generations WHERE generation<=9223372036854775807 ORDER BY generation DESC LIMIT 1
```

```text
SEARCH ui_index_generations USING INTEGER PRIMARY KEY (rowid<?)
```

### PendingRunPage

writer/backfill专用；受影响Run持久集合按不可变run_id续跑，每批至多k，不能从已改变heads重算是否受影响。

```sql
SELECT run_id FROM ui_pending_runs WHERE generation=?1 AND source_seq=?2 AND run_id>?3 ORDER BY run_id LIMIT ?4
```

```text
SEARCH ui_pending_runs USING COVERING INDEX sqlite_autoindex_ui_pending_runs_1 (generation=? AND source_seq=? AND run_id>?)
```

<!-- CR044_END_PROPOSALS -->


## 附录 C：同事务投影维护 SQL 与计划

这里登记13条writer/backfill维护语句（原12条＋LiveGenerationAdvance），不计入60项baseline read-model登记；另复用附录B的ServingGeneration（live writer选代）和WatermarkSeek（批内最后写入后取W），不复制SQL或虚增baseline计数。Revision 4改变PublicationInsert、WinnerInsert、GenerationAdvance、GenerationReady并新增LiveGenerationAdvance；这些SQL的当前计划以本轮component记录为准，未改变的历史计划按§6复用。VALUES/UPSERT没有EQP读节点不表示写成本为0。每个VALUES给完整键一行；backfill调用次数/断点计入子批500行/1MiB，live完整fanout同事件事务完成，不能套用停批限额（401）。WinnerInsert/PublicationInsert选择普通INSERT，重复键即完整性错误并回滚，不静默忽略（305）；子项与checkpoint同事务，正确恢复应从下一个键继续。DEFAULT为4，迁移把已有行显式改3。三个创建点都须显式写4：cc855cb9 `ui.rs:25` inserted、:188 backfill、:251 begin_new_generation（main :25 inserted、:172 backfill初始化、:184 backfill内hole repair）。Reader要求access_version=4。fresh空events直接ready/active；非空重建ready=0/active=0。后续重建保留健康active代，303要求切代失败时回滚恢复它。

### ProjectionInsert

一源事件恰一次：live只写active/ready/v4代，backfill只在完成该源事件的事务写building代；重复键是错误，不用IGNORE跳过。

```sql
INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12);
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### TaskHeadUpsert

one exact generation/task; run_id immutable; unknown timestamps normalized to zero。

```sql
INSERT INTO ui_task_heads(generation,task_id,run_id,state,known,started_sec,started_ns) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(generation,task_id) DO UPDATE SET state=excluded.state,known=excluded.known,started_sec=excluded.started_sec,started_ns=excluded.started_ns;
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### AttemptHeadUpsert

one exact generation/attempt; task_id immutable。

```sql
INSERT INTO ui_attempt_heads(generation,attempt_id,task_id,state,started_at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(generation,attempt_id) DO UPDATE SET state=excluded.state,started_at=excluded.started_at;
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### TaskFactUpsert

one generation/task/source event final state; backfill fanout counts against sub-batch limits; live fanout commits atomically。

```sql
INSERT INTO ui_task_facts(generation,seq,task_id,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(generation,task_id,seq) DO UPDATE SET birth=max(birth,excluded.birth),state=excluded.state,running_count=excluded.running_count,running_attempt_id=excluded.running_attempt_id,rank_known=excluded.rank_known,started_sec=excluded.started_sec,started_ns=excluded.started_ns;
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### PublicationInsert

每个exact publication成员一行；普通INSERT的重复键是错误，连同checkpoint及本事务其它写入回滚（305），不能IGNORE掩盖恢复错误。

```sql
INSERT INTO ui_evidence_publications(generation,evidence_id,seq) VALUES(?1,?2,?3);
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### WinnerInsert

同一 source_seq 的所有 Task/Attempt 子变化完成后，按受影响 Run 去重，每个 Run 一行；NULL 是明确的无 winner 事实。断点与事实同事务提交；普通INSERT拒绝一切重复键并回滚，即使内容相同也视为恢复错误（305），不保留DO NOTHING分支。

```sql
INSERT INTO ui_run_winner_facts(generation,run_id,seq,task_id) VALUES(?1,?2,?3,?4);
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```

### GenerationCreate

one new generation; checked successor of BuildStatus; ?3 is 1 only for an empty events database, otherwise 0。

```sql
INSERT INTO ui_index_generations(generation,target_watermark,access_version,index_ready,active) VALUES(?1,?2,4,?3,?3);
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### GenerationAdvance

仅building代使用的整项断点CAS，包含旧pending_seq/key；最后完成时将两者同时清NULL。?8是BuildStatus返回的原始canonical TEXT字节（402），不是重新编码的等价JSON。?2为最后完整源seq，?3为扩展后的target，均不倒退；最终Ready判断前?3必须来自批内最后写入后的WatermarkSeek。必须恰好1行，0行是完整性/恢复错误并整笔回滚，不能把同seq不同子断点当成功；live使用下面独立语句。

```sql
UPDATE ui_index_generations SET indexed_through=?2,target_watermark=?3,pending_seq=?4,pending_key=?5 WHERE generation=?1 AND indexed_through=?6 AND pending_seq IS ?7 AND pending_key IS ?8 AND access_version=4 AND index_ready=0 AND active=0 AND ?2>=indexed_through AND ?3>=target_watermark;
```

```text
SEARCH ui_index_generations USING INTEGER PRIMARY KEY (rowid=?)
```


### LiveGenerationAdvance

仅完整应用源事件后的active/ready/v4代使用；完整fanout、ProjectionInsert先于该更新，诊断事件在其后追加并递归完成自身投影。标量max保证嵌套诊断先推进后外层旧seq不会回退，不用旧水位CAS拒绝合法外层提交。必须恰好1行，否则整笔事务回滚；不允许越过未完成的源事件（301/401）。

```sql
UPDATE ui_index_generations SET indexed_through=max(indexed_through,?2),target_watermark=max(target_watermark,?2) WHERE generation=?1 AND access_version=4 AND active=1 AND index_ready=1 AND pending_seq IS NULL AND pending_key IS NULL;
```

```text
SEARCH ui_index_generations USING INTEGER PRIMARY KEY (rowid=?)
```

### GenerationDeactivate

unique partial active index；至多1行（首次无active可为0），与GenerationReady同事务且先执行。只有已确认building完整追到写后W才尝试切代；Ready未恰好影响1行时必须回滚本Deactivate及该批所有写入，不能提交无active的中间状态（303）。

```sql
UPDATE ui_index_generations SET active=0 WHERE active=1;
```

```text
SEARCH ui_index_generations USING INDEX ui_one_active_generation (active=?)
```


### GenerationReady

目标必须是building/v4且无pending，?2=W是同事务批内最后一次可能追加events的写入之后重读的最大seq（301）。indexed_through与target_watermark均须等于W。调用者要求affected_rows==1；0行（stale W/错误generation/未完成/重复Ready）或执行错误都回滚整个切代事务、保留原健康active代（303），不能把0行视为幂等成功。

```sql
UPDATE ui_index_generations SET index_ready=1,active=1 WHERE generation=?1 AND access_version=4 AND index_ready=0 AND active=0 AND pending_seq IS NULL AND pending_key IS NULL AND indexed_through=?2 AND target_watermark=?2;
```

```text
SEARCH ui_index_generations USING INTEGER PRIMARY KEY (rowid=?)
```

### PendingRunInsert

与每个实际变化的Task/Attempt事实及子断点同事务；唯一Run键去重。同一source完成后才以PendingRunPage发布完整winner；该源的有界清理由每个winner提交时按精确键删除。

```sql
INSERT INTO ui_pending_runs(generation,source_seq,run_id) VALUES(?1,?2,?3) ON CONFLICT(generation,source_seq,run_id) DO NOTHING;
```

```text
(no EQP rows: single keyed VALUES operation)
```

### PendingRunDelete

```sql
DELETE FROM ui_pending_runs WHERE generation=?1 AND source_seq=?2 AND run_id=?3;
```

```text
SEARCH ui_pending_runs USING INDEX sqlite_autoindex_ui_pending_runs_1 (generation=? AND source_seq=? AND run_id=?)
```

## 附录 D：004 的每条迁移语句计划

§5完整34条DDL在revision 3的populated/empty 003 scratch执行；revision 4只添加backfill/live/Ready约束的SQL注释，无新DDL语句或结构变化。revision 3仅6条改变或新增的语句重测EQP，其余28条相同SQL计划按revision 2复用，完整SQL始终以§5为准。新pending_key CHECK验证的是小的代元数据表，旧行access_version UPDATE也仅扫描代元数据，二者不是请求热路径。TaskHead删除phase的DDL另在空scratch补测EQP；其读取已测N/16N。保留权威evidence索引建非空数据仍有成本，EQP无节点不等于零工作；无acceptance索引。运行器/rollback/旧binary的历史review实验见§4/§7，本轮不冒称重跑。

| ID | §5语句（长句缩写） | observed EQP | 来源 |
|---|---|---|---|
| M01 | `BEGIN;` | (no EQP rows) | rev2相同SQL复用 |
| M02 | `ALTER TABLE ui_index_generations ADD COLUMN access_version INTEGER NOT NULL DEFAULT 4 CHECK(access_version IN (3,4));` | (no EQP rows) | rev3重测 |
| M03 | `UPDATE ui_index_generations SET access_version=3;` | SCAN ui_index_generations | rev3重测 |
| M04 | `ALTER TABLE ui_index_generations ADD COLUMN pending_seq INTEGER REFERENCES events(seq);` | (no EQP rows) | rev2相同SQL复用 |
| M05 | `ALTER TABLE ui_index_generations ADD COLUMN pending_key TEXT CHECK( (pending_seq IS NULL AND pending_key IS NULL) OR (pending_seq IS NOT NULL AND…` | (no EQP rows) | rev3重测 |
| M06 | `ALTER TABLE ui_event_index RENAME TO ui_event_index_v3;` | (no EQP rows) | rev2相同SQL复用 |
| M07 | `CREATE TABLE ui_event_index( generation INTEGER NOT NULL REFERENCES ui_index_generations(generation), seq INTEGER NOT NULL REFERENCES events(seq)…` | (no EQP rows) | rev2相同SQL复用 |
| M08 | `CREATE INDEX ui4_events_run_seq ON ui_event_index(run_id,seq,generation);` | (no EQP rows) | rev2相同SQL复用 |
| M09 | `CREATE INDEX ui4_events_iteration_seq ON ui_event_index(iteration_key,seq,generation);` | (no EQP rows) | rev2相同SQL复用 |
| M10 | `CREATE INDEX ui4_events_attempt_seq ON ui_event_index(attempt_id,seq,generation);` | (no EQP rows) | rev2相同SQL复用 |
| M11 | `CREATE INDEX ui4_events_role_seq ON ui_event_index(role,seq,generation);` | (no EQP rows) | rev2相同SQL复用 |
| M12 | `CREATE INDEX ui4_events_session_seq ON ui_event_index(session_id,seq,generation);` | (no EQP rows) | rev2相同SQL复用 |
| M13 | `ALTER TABLE ui_event_index ADD COLUMN input_id TEXT;` | (no EQP rows) | rev2相同SQL复用 |
| M14 | `ALTER TABLE ui_event_index ADD COLUMN task_id TEXT;` | (no EQP rows) | rev2相同SQL复用 |
| M15 | `ALTER TABLE ui_event_index ADD COLUMN candidate_id TEXT;` | (no EQP rows) | rev2相同SQL复用 |
| M16 | `ALTER TABLE ui_event_index ADD COLUMN kind TEXT;` | (no EQP rows) | rev2相同SQL复用 |
| M17 | `CREATE INDEX ui_events_input_kind_h ON ui_event_index(generation,input_id,kind,seq) WHERE input_id IS NOT NULL;` | (no EQP rows) | rev2相同SQL复用 |
| M18 | `CREATE INDEX ui_events_task_kind_h ON ui_event_index(generation,task_id,kind,seq) WHERE task_id IS NOT NULL;` | (no EQP rows) | rev2相同SQL复用 |
| M19 | `CREATE INDEX ui_events_candidate_kind_h ON ui_event_index(generation,candidate_id,kind,seq) WHERE candidate_id IS NOT NULL;` | (no EQP rows) | rev2相同SQL复用 |
| M20 | `CREATE INDEX evidence_candidate_outcome ON evidence(candidate_id,outcome);` | (no EQP rows) | rev2相同SQL复用 |
| M21 | `CREATE TABLE ui_run_winner_facts( generation INTEGER NOT NULL REFERENCES ui_index_generations(generation), run_id TEXT NOT NULL REFERENCES runs(r…` | (no EQP rows) | rev2相同SQL复用 |
| M22 | `CREATE TABLE ui_task_heads( generation INTEGER NOT NULL REFERENCES ui_index_generations(generation), task_id TEXT NOT NULL, run_id TEXT NOT NULL,…` | (no EQP rows) | rev3重测 |
| M23 | `CREATE INDEX ui_task_head_rank ON ui_task_heads(generation,run_id,state,known DESC,started_sec DESC,started_ns DESC,task_id);` | (no EQP rows) | rev2相同SQL复用 |
| M24 | `CREATE TABLE ui_attempt_heads( generation INTEGER NOT NULL REFERENCES ui_index_generations(generation), attempt_id TEXT NOT NULL, task_id TEXT NO…` | (no EQP rows) | rev2相同SQL复用 |
| M25 | `CREATE INDEX ui_attempt_head_task ON ui_attempt_heads(generation,task_id,state,attempt_id);` | (no EQP rows) | rev2相同SQL复用 |
| M26 | `CREATE TABLE ui_task_facts( generation INTEGER NOT NULL REFERENCES ui_index_generations(generation), seq INTEGER NOT NULL REFERENCES events(seq),…` | (no EQP rows) | rev2相同SQL复用 |
| M27 | `CREATE INDEX ui_task_birth_h ON ui_task_facts(generation,run_id,birth,seq,task_id) WHERE birth=1;` | (no EQP rows) | rev2相同SQL复用 |
| M28 | `CREATE TABLE ui_pending_runs( generation INTEGER NOT NULL REFERENCES ui_index_generations(generation), source_seq INTEGER NOT NULL REFERENCES eve…` | (no EQP rows) | rev3重测 |
| M29 | `CREATE TABLE ui_evidence_publications( generation INTEGER NOT NULL REFERENCES ui_index_generations(generation), evidence_id TEXT NOT NULL, seq IN…` | (no EQP rows) | rev2相同SQL复用 |
| M30 | `UPDATE ui_index_generations SET active=0 WHERE active=1;` | SEARCH ui_index_generations USING INDEX ui_one_active_generation (active=?) | rev2相同SQL复用 |
| M31 | `INSERT INTO ui_index_generations(generation,target_watermark,access_version,index_ready,active) SELECT coalesce(max(generation),0)+1,(SELECT coal…` | SEARCH ui_index_generations<br>SCALAR SUBQUERY 1<br>SEARCH events<br>SCALAR SUBQUERY 2<br>SCAN events USING COVERING INDEX events_project_seq<br>SCALAR SUBQUERY 3<br>SCAN events USING COVERING INDEX events_project_seq<br>SEARCH ui_evidence_publications USING COVERING INDEX sqlite_autoindex_ui_evidence_publications_1 (generation=?)<br>SEARCH ui_pending_runs USING COVERING INDEX sqlite_autoindex_ui_pending_runs_1 (generation=?)<br>SEARCH ui_task_facts USING COVERING INDEX sqlite_autoindex_ui_task_facts_1 (generation=?)<br>SEARCH ui_attempt_heads USING COVERING INDEX sqlite_autoindex_ui_attempt_heads_1 (generation=?)<br>SEARCH ui_task_heads USING COVERING INDEX sqlite_autoindex_ui_task_heads_1 (generation=?)<br>SEARCH ui_run_winner_facts USING COVERING INDEX sqlite_autoindex_ui_run_winner_facts_1 (generation=?)<br>SEARCH ui_event_index USING COVERING INDEX sqlite_autoindex_ui_event_index_1 (generation=?)<br>SEARCH ui_event_index_v3 USING COVERING INDEX sqlite_autoindex_ui_event_index_v3_1 (generation=?)<br>SEARCH ui_iteration_ranges USING COVERING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=?) | rev3重测 |
| M32 | `INSERT INTO schema_migrations VALUES(4,'2026-11-28T00:00:00Z');` | (no EQP rows) | rev2相同SQL复用 |
| M33 | `PRAGMA user_version=4;` | (no EQP rows) | rev2相同SQL复用 |
| M34 | `COMMIT;` | (no EQP rows) | rev2相同SQL复用 |

## 附录 E：D-D 的生产者 → 受影响 Run 映射与共享 reducer

本表从 `cc855cb9` 的真实生产 INSERT、状态 CAS、`AttemptMove` 和源事件构造处反查；路径简写相对于 `crates/hoh-core/src/persistence/`。这定义实施轮共享 reducer 的输入闭包，**不声称本轮已经实现或执行该 reducer**。main `50d8fd60` 另经 git 核对 started_at、acceptance 和项目 scope 路径；本表其余行号仍固定属于 cc855cb9，不把两版行号混用。原始材料：`cr044rev2-producer-kinds.log`、`cr044rev2-mapping-core.log`、`cr044rev2-mapping-details.log`；附录 A 的60个计数仅是旧 read-model 执行点，以下是 writer/backfill 的输入映射。

### E.1 如何取得受影响 Runs、稳定子键与恢复

共享reducer输入是源事件、该generation在事件前/已提交子项后的状态及不可变身份。live/backfill同一函数；业务转换共用规则。严禁读取事务结束时的mutable tasks.state/attempts.state作为历史H，或用event.run_id代替变化身份集合。

1. birth从task_id、tasks[]/tasks map取得；其它转换从task_id、嵌套task、promoted[]、attempt_id及共享转换结果取得。Attempt→Task通过其不变task_id，Task→Run经ImmutableTaskMeta的PK或明确已知归属；不从child_id前缀/当前Run/role推断。缺少必需身份或不可分类时诊断+空语义变化集，不失效整代（105）；基础event仍保留，不产生猜测winner。
2. **不可变枚举基集。** payload数组/map按照存储时的原始顺序，键含字段路径、成员字节终点与成员identity；数字字节地址是源文本的位置，不是已处理数量。run.cancelled枚举`ui_task_birth_h`中本Run、birth_seq<source_seq的出生事实，键为(birth_seq,task_id)，复用HistoricalTaskSameSeq/Page两次seek；不按当前state过滤base、不读heads枚举。每个取出的身份才用head读取旧状态并决定转换；已取消的项仍在base中，所以重启不会跳项。Attempt变化由明确payload的attempt_id承载，不遍历RUNNING heads。出生/更新同一Task多次时按源顺序应用，TaskFactUpsert保留该seq最终事实；最后才生成winner。
3. **持久checkpoint。** `pending_seq`是当前源seq；`pending_key`为版本化JSON，phase取tasks/publications/winners/finish，另保存最后完整成员的上述键、必要的嵌套字段与解析状态。进入新phase时用该phase的起始键，处理成功后才推进；pending_seq与key必须同时有值，且indexed_through<pending_seq≤target。DDL CHECK拒绝无key、倒退源seq或ready/active时的pending；Rust按phase验证键完整形状、单调性与source身份，不接受损坏cursor为“从头再来”。canonical编码与旧值字节原样回传遵循附录B/GenerationAdvance（402）。事务重试先重读已提交checkpoint、从其后恢复；不把已提交Publication/Winner重插，重复就是错误（305）。
4. **受影响Run跨子批持久化。** 每个实际排名输入变化把Run插入`ui_pending_runs(generation,source_seq,run_id)`，与heads/task facts和checkpoint同事务。纯PID/log/cancel_requested、candidate/evidence变化不插Run。所有tasks/attempts/publications完成才进入winners，按PendingRunPage的run_id键逐批取，TaskHeadWinner取得task_id或NULL，WinnerInsert和PendingRunDelete及cursor同事务；不回退非空winner。此工作集合避免在恢复时扫描`ui_task_facts WHERE seq=?`或从已改变heads反推变化，故本稿不增加(generation,seq,task_id)索引；若实施改用这种恢复算法必须先增加/登记该索引，不能沿当前PK扫描。
5. **限额与字节（只适用于backfill子批，401）。** 每子批≤500派生行写入，包括heads、task facts、pending Run集合、winner、publication及checkpoint；预留完整单个原子子项的写行额度，放不下则在该项之前停。identity/fanout输入字节与跨批解析缓冲合计≤1MiB，不能把整个tasks[]/published[]在每批重新解码而只计输出。payload读取使用按events.seq/rowid打开的只读SQLite incremental blob读取有限字节片（rusqlite 0.41.0的blob feature，§5列Cargo提案；304），流式解析并保存可恢复边界/解析状态；不把SQL json_extract全数组或反复从头读前缀冒充有界解码。该非SQL读取同样登记、计入输入字节和实际I/O探针。首次写入任何语义子项前，先以tasks阶段的validation子键跨批验证完整源结构与必需身份，验证期间只推进checkpoint；发现损坏后整个事件为空变化集，不能先提交部分heads再声称空变化。验证完成后按原始键消费一次；这是同一pending源的两个流式阶段，不是第二轮全库events回填。大于剩余额度的单个成员继续流式读取，不得以“首项例外”越过1MiB。无法解析/身份缺失遵循105的显式诊断及空变化集；合法大payload必须分片完成，不能仅因大小而跳过。若合法单身份本身无法在原界内处理，停止交CTO，不截断、不加未授权大小上限。具体Rust流式接线和字节探针仍待实施；本轮SQL组件不证明该输入解码预算。
6. **完成与Host。** backfill源全部子项结束才普通INSERT一条ui_event_index并清pending、推进indexed_through；所有写入（含新增诊断事件）后重读W，未消费的诊断留在原代下一子批，直到indexed_through=target=W且无pending再切代。Deactivate之后Ready必须恰好1行，否则整笔回滚（301/303）。building从不接受live写入；live以完整源事件为事务单位，同一原子提交内完成全部派生行与ProjectionInsert，LiveGenerationAdvance单调推进后才追加/索引诊断。live无跨事务子断点，不适用500行/1MiB停批规则，不能提交半个事件的heads/winners（401）；二者不混用frontier。Host用四元progress key，子键改变就是进展；ready后挂起等待并可被live失败唤醒。SQL存储组件会在每个提交边界终止进程、重开同库按键恢复；实际Host循环驱动、多phase真实producer、流式payload、kill发生在事务内以及live-failure唤醒均须实施轮测试，不能用组件PASS替代。

### E.2 有排名输入或 Task 生存期变化的生产者

表中“所属 Run”均按 E.1 的真实 Task/Attempt 归属解析；多数现有生产者为 Run scope，但算法对 project scope 使用同一解析，不过滤 run_id=NULL。

| 真实生产者、事件与源码 | reducer 的变化身份/语义 | 受影响 Run 的取得与 scope |
|---|---|---|
| `plan.rs:258/:280/:311`，plan.imported | `tasks[]` 每个 task_id 的 birth/初始状态；同 seq 多 Task | 每个新 Task 的 run_id 去重；源 event 为 Run scope |
| `drafting.rs:115/:121`、`drafting/revisions.rs:101/:118`，spec.drafting | 明确 task_id 的 READY birth；spec_draft 无 spec 时仍有 Run | 新 Task 所属 Run；Run scope；spec.draft_requested 通知不重复 birth |
| `spec_review.rs:98/:112`，spec_review.opened | 明确 task_id 的 review Task birth | Task 所属 Run；Run scope |
| `verification.rs:220/:238`，verification.round_opened | `tasks.qa/reviewer` 的 READY birth；保存该 round 的成员身份供后续关闭使用 | 两个 Task 的所属 Run 去重；Run scope；source_task_ids 仅关联，不冒充新 Task |
| `consult/children.rs:97/:116`，task.consult | child task_id 的 READY birth；parent_task_id 不是新建目标 | child 所属 Run；Run scope |
| `wakes.rs:1083/:1180`，supervisor.allocated；`attempts.rs:355` | task_id 的 LEASED birth 和 attempt_id 的 PREPARED birth；attempt 可由 insert_prepared 无独立 attempt.created 事件创建 | task/attempt 的所属 Run；Run scope；不能漏掉直接 insert_prepared 路径 |
| `attempts.rs:405/:450/:534`，attempt.created / attempt.moved | 明确 attempt_id/task_id，state 或 from→to；STARTING 时读 Store write-once started_at。只改 Attempt 不擅自把 Task 置 RUNNING | Attempt→Task→Run；Run scope；adapter 与 runner 共用 sink |
| `runner.rs:941/:1344/:1360/:1387`，启动时 attempt.moved、effect.started / attempt.tracking | Attempt STARTING→RUNNING 及 runner 对 LEASED Task→RUNNING 的共享规则；effect/跟踪本身不重复计为新的 Task transition | attempt_id→Task→Run；Run scope；按实际事件顺序更新，不读未来 Task state |
| `runner.rs:878–935`，runner.refused{reason:"repair_refused"} | 对明确task_id执行LEASED或RUNNING→BLOCKED；只有runner.refused，没有另一个task.*事件；其它refused原因不套用 | Task所属Run；RUNNING退出排名；§7 replay必须含此子例（202） |
| `results.rs:203/:323–324/:332`，candidate_ready | 保留202点名的IMPLEMENTED→VERIFYING；该调用在同一Commit还先执行RUNNING→IMPLEMENTED，事件明确含task_id，必须折叠为该seq的最终VERIFYING事实 | Task所属Run；此入口的完整CAS链使Task离开RUNNING，必须更新winner，不能只看最后一条CAS而归为无排名影响（202） |
| `decide.rs:539/:547/:576/:614`，decision.applied | `details.task={task_id,from,to}`；Dispatch 同时创建 PREPARED attempt_id；TransitionTask 改对应 Task，纯 Run/assumption 不改变任务排名 | 明确 task/attempt 归属去重；Run scope |
| `rounds.rs:235/:344/:375/:395`，schedule.round | `promoted[]` PENDING→READY，选中 task_id→LEASED，attempt_id PREPARED birth；waited/rejected 是诊断而非状态转换 | promoted 与 selected 的所属 Run 去重；Run scope；无 selected 的纯 rejection round 不制造 winner |
| `drafting.rs:247/:386`，spec.draft_dispatched / spec.draft_completed；`draft_approval.rs:134/:198` | task_id 的派发/完成/审批 exit，按共享 drafting 规则转换；派发含 attempt_id 的 PREPARED birth；question.answered 的 draft 分支选 approve/reject 后状态 | 明确 Task/Attempt 的 Run；Run scope |
| `spec_review.rs:513/:501/:641`，spec_review.reported / spec_review.ended | 对已知 review task_id 执行 end_task 规则；报告本身与状态变化分开，重复报告不重复转换 | Task 所属 Run；Run scope |
| `attempts.rs:565`，task.implemented；`runner.rs` settle 与 `completion.rs:428/:564/:754/:819` | 成功 settle 的 Task 完成；task.reverify / task.rework / task.protocol_correction 的 task_id→READY；need_decision 阻塞走共享规则；不能仅按 Attempt SETTLED 假定 Task 一定 IMPLEMENTED | 对应 Task 的 Run；Run scope；correction、blocked、consult 分支保留原例外 |
| `retry.rs:100/:158/:237/:650/:706`；`readiness.rs:527/:556` | supervisor.turn_failed→CANCELLED；task.retry_scheduled→READY；task.blocked/unblocked 明确 task_id 的目标状态。只是 attempt_count/时间累计时不新增排名事实 | Task/Attempt 归属 Run；Run scope |
| `need.rs` 的 task 级 need_decision，与 `verification.rs:625/:1002`、`closing.rs:788/:1679/:1748`、`completion.rs:835` | 仅共同调用链真实产生 Task→BLOCKED 的分支改变排名；纯 Run 级问题不改任何 Task | subject/task_id 的真实 Task 归属；Run scope，不因 kind 一律 BLOCKED |
| `questions.rs:727/:977/:1014`，question.answered / decision.applied；`draft_approval.rs:198` | task_id、subject、exit 与 choice 驱动共享 question exit 表（continue/rework/reverify/redispatch/draft）；Run 级回答本身不推导 Task 转换 | 实际变化 Task 的 Run；Run scope |
| `closing.rs:446/:650/:684/:1289/:1538` | task.cancelled、task.rework、task.superseded 的 task_id；verification.round_closed 经该 round 的 qa/reviewer 成员完成 IMPLEMENTED→VERIFYING→ACCEPTED；published[] 另为 publication fanout，不能当 task ids | 实际变化 Task 的 Run 去重；Run scope；不把 source_task_ids 一律标 ACCEPTED |
| `join.rs:401`，task.accepted；`spec/tasks.rs:87/:126`，task.migrated / task.cancelled | 明确 task_id 的 ACCEPTED/CANCELLED，或共享 spec migration guard 确认的 unblock→READY；仅 spec_id/revision 更新不伪造排名状态变化 | Task 所属 Run；Run scope；task.replaced 是关联记录，不创建目标 Task |
| `consult/state.rs:47`、`consult/returned.rs:214/:290` | consult 非终态 CAS 沿所属业务事件；task.consult_finished 的 child task_id 按共享规则结束为 IMPLEMENTED 或 CANCELLED，不能把父 Task 一同结束 | child 所属 Run；Run scope；project sweep 只是调度入口，每个 child 的事件仍用自身 Run |
| `wakes.rs:479/:488/:2204/:2220`，supervisor.rearmed / supervisor.withdrawn | 明确或 attempt_id 间接指向旧 supervisor Task 的 CANCELLED；没有任务变化的 wake 记录不影响排名 | Attempt→Task→Run；Run scope；supervisor.closed/superseded/deferred 的纯 wake 状态不自动改变 Task |
| `control.rs:196/:217/:230`，pause.withdrawn / blocked.withdrawn | PREPARED Attempt→CANCELLED；对应 LEASED Task→READY，supervision Task→CANCELLED | each attempt_id/task_id 的 Run 去重；Run scope |
| `control.rs:413/:442`，cancel.reaped 与 attempt.moved；`:558/:581/:640`，run.cancelled | Attempt 的实际状态变更由 attempt.moved 承担；完成取消时按共同 guard 将本 Run 未终结 Task 置 CANCELLED，已完成 consult/ACCEPTED/CANCELLED 不再变更 | affected Task/Attempt 归属；当前取消命令与事件均为 Run scope，多个身份需 fanout；不是把 cancel.diagnostic 当状态事实 |
| `reconcile.rs:454/:500/:536/:542`，reconcile.attempt（含 host-start） | 明确 attempt_id/task_id 与 `attempt.to`、`task.to`，NULL to 保持原状态；应用 retry/supervision/consult 例外；attempt.moved 已应用的变化不重复 | **实际为 `run_id=Some(row.run_id)`（:535），main 同为 Run scope**；全项目 reconcile 逐 Attempt 生成各自 Run 事件，不改写为 project scope |

`writer::compare_and_set`（:1880 后；Task SQL :2004）是共同 CAS sink，不是额外源事件；直接 Task SQL 的 consult 路径已列入。`writer.rs:1391` 的 doctor `scratch_task` 是独立诊断 Store 的播种 helper，没有项目 task birth 事件，不拿它证明项目 reducer 完整性。实现轮用真实项目 Store 生产者逐 H replay，不能用这个 helper 或测试用裸 SQL 代替生产闭包。

### E.3 项目 scope 的真实生产路径：不要伪造受影响 Runs

| 项目级来源、源码 | 实际写入与 affected-Run 集合 |
|---|---|
| host-start 外层 reconcile.started/completed，`reconcile.rs:122/:138/:286/:300` | `run_id=None`；只记录 host epoch / reconcile 边界，不改变 Task/Attempt 排名，集合为空。实际 Attempt 变化由 E.2 的 Run-scoped reconcile.attempt 及 attempt.moved 表示。纠正 D-D 例示和上轮初步稿把 reconcile.attempt 本身当 project scope 的说法，不改变 D-D“按受影响身份 fanout”的决定 |
| 停止 Run 的 recovery record：`recovery.rs:25` 的 candidate.reconcile_failed / candidate.reconcile_recovered / candidate.stale；`writer.rs:1810/:1832/:1853`、`hold.rs:38` | Record 经唯一 INSERT 的 project_scoped 转为 `run_id=NULL`，原 run_id 放入 payload。改变 candidate、issue、报告或 cancel_requested 的记录不改变 Task/Attempt 的 state/start 排名，集合为空；后续真实取消仍用其 Task/Attempt 事件。不能仅因 payload.run_id 存在就发布 winner |
| evidence 恢复 `evidence.rs:137/:290` 及 integrity/issue 记录 | stopped Run 的 RecordingSource::Recovery 可成为 project scope；只是 evidence/candidate/issue 事实，排名集合为空。仍维护 evidence/publication 所需投影，但不是 Run winner 变化 |
| 取消/恢复诊断 `control.rs:399/:435`、`reconcile.rs:570`；writer Record 重定域 | cancel.diagnostic / reconcile.diagnostic 可成为 project scope；不改变 Task/Attempt state，集合为空。源码没有一个项目级“把全部 Runs 的 Task 取消”的生产事件；不能凭措辞构造这种 producer |
| 项目 consultation sweep，`consult/returned.rs:23/:43/:68` | sweep 可从项目遍历工作，但真实 task.consult_finished 根据 request 的 Run 发出；变化集合按 child 的归属，不按外层 sweep scope |
| 其它 Record 公开输出、outbox 记账、supervisor.step_failed（`hold.rs:38` 的 RECORD_KINDS） | 可有 project scope，均无任务排名输入变化；空集合。未来若新增 project-scope 排名生产者，必须输出同一共享 reducer 的真实 changed identities，按 E.1 取 distinct Runs；不得给 ui_event_index 填假 run_id |

两个版本的真实 rank-changing 事件以上述 Run-scoped 路径为主；目前未发现 project-scoped record 直接改变排名输入。这个审计结论不能成为 reducer 忽略 project-scope 的理由。实施 Store replay 测试须覆盖真实 host-start reconcile、取消、stopped Run recovery/diagnostic 的项目事件（对每个 Run 的 winner 不误增），以及真实 Run 变化在每个 H 与独立逐事件 replay 的一致性；跨 Run/project-scope fanout 算法另用明确标为 synthetic 的 reducer fixture 覆盖、不得称其为现有真实 producer。历史revision 2 §6 的 project-scope SQL fixture 只证明新表能保留相同 source_seq 下多个 Run 的 winner，**不是这些 Store replay 测试的执行证据**。

### E.4 Addendum 4：实施基线 444eec4e 的机械生产者审计

本节覆盖前面 cc855cb9 表的增补和纠正；行号固定于 **444eec4e026b48c39dd7d1279f8fa6ca38206b25**，均相对于 `crates/hoh-core/src/persistence/`（另标全路径的除外）。检索先枚举 `INSERT/UPDATE tasks/attempts/evidence/acceptance_results`、所有 `Change::Task`、`move_task`、`move_attempt`、`insert_prepared`、`end_task`，再向上追到公共 Store job 和调用者；不能只从已知 event kind 反推。原始检索和逐段源码在本轮 `s5-impl2-003/006/007/008/009/010/011/012/013/014/018/021-*.log`；这些是诊断记录，下表本身给出可独立核查的位置与字段。

审计值域：facts/heads 复制 Task 的 `task_id/run_id/state`、Attempt 的 `attempt_id/task_id/state/started_at`；排名计数与规范 UTC 键由这些值派生。`ImmutableTaskMeta` 只读取不可变 `run_id/role/writer/kind/created_seq`（`query_sql/identities.rs:21`）。Task 的 spec_id/revision/layer/attempt_count/blocked_reason/next_retry_at/wait_rounds/first_eligible_seq 不在 facts/heads 中，不得从它们的当前值重建历史状态。所有 run winner 都是派生值，无权威 winner UPDATE；每一项实际改变排名输入后按所属 Run 去重发布（E.1）。

#### E.4.1 创建及共同写入出口

| ID | SQL/共同出口与全部上游调用入口 | 同提交事件；决定值的字段/规则 |
|---|---|---|
| P01 | `plan.rs:258`，`import`→公共 import_plan | `plan.imported` :311，`tasks[].task_id/state`；Run 取事件明确 run_id；role/writer/created_seq 为创建后不变元数据 |
| P02 | `drafting.rs:115`，draft step | `run.transitioned` 后 `spec.drafting` :121，`task_id`→READY；无 spec 不影响归属 |
| P03 | `drafting/revisions.rs:101`，revision step | `spec.draft_requested` :111、`spec.drafting` :118；同一 `task_id` 仅后一事件记 READY birth |
| P04 | `spec_review.rs:98`，open | `spec_review.opened` :112，`task_id`→READY；report/review 标识不替代 task 身份 |
| P05 | `verification.rs:220`，open；results acceptance、verification::reverify（closing/questions 调用） | `verification.round_opened` :238，`tasks.qa/reviewer` 各 READY；`source_task_ids` 是既有来源任务，不能当 birth |
| P06 | `consult/children.rs:97`，consult 路由 | `task.consult` :116，`task_id`→READY；parent_task_id 不变 |
| P07 | `wakes.rs:1083`，allocate | `supervisor.allocated` :1180，`task_id`→LEASED、`attempt_id`→PREPARED；可先有 rearmed/probe 事件，不能重复 birth |
| P08 | `attempts.rs:358`，insert_prepared；仅 `attempts::create` :400 与 `decide::lease_task` :676 直接调用 | create 发 `attempt.created` :405，`attempt_id/task_id/state=PREPARED`；lease_task 的调用者 decide dispatch、rounds、drafting dispatch、wakes allocation 分别用下表事件携带两个身份；start 初始 NULL |
| P09 | `writer::compare_and_set` 是普通 Task state SQL sink；`writer::write` 是内部调用者，生产 Task CAS 来自 E.4.2 已审计 producer | Addendum 6 收紧公开 `Store::commit`：含 `Change::Task` 的整个 Commit 在提交 writer 前以 `PersistError::UnauditedStateChange { id, change }` 拒绝，即使同时带事件；seq、权威行、派生 heads/facts、outbox 均不变。`Change` 用无兜底分支的穷尽 match 分类；Run/Unblock/Touch 的理由见 E.6。内部 producer 仍走原 writer 路径，以同提交事件决定复制值，不从事后 mutable row 合成 |
| P10 | `consult/state.rs:47`，由 writer::compare_and_set :2002 转入 | 非终态 CAS 沿原调用者事件；CANCELLED 改走 returned::end :45；不接受普通 IMPLEMENTED/VERIFYING/ACCEPTED，finished 后不再变化 |
| P11 | `attempts.rs:459`，move_attempt | 始终 `attempt.moved` :540，`attempt_id/task_id/from/to`；仅 Attempt state 变化，不能无条件推导 Task RUNNING/IMPLEMENTED；write-once started_at 的全部入口见 §3.2 D-C1 |
| P12 | P11 的全部直接调用 | `attempts::apply` :222（Store::move_attempt→adapter::step）、`attempts::end` :280（adapter end）、`control` :197/:453/:540、`runner` :889/:941/:1345/:1647、`reconcile` :455、`wakes` :2185；各自额外 Task 变化见 E.4.2，只有 P11 写 Attempt state |
| P13 | `writer.rs:1391` scratch_task | doctor 隔离 Store 直接播种 LEASED/doctor，无产品 task birth；不是项目 reducer 完整性证据。三个 standalone adapter 的 started_at 仍受 Store 不变量约束 |

#### E.4.2 所有 Task 状态调用点、同提交事件与条件

| ID | CAS/SQL、调用者 | 同提交事件及决定字段（不把其它事务当作同提交） |
|---|---|---|
| P14 | `decide.rs:521/:567/:579`，decision apply 的 Dispatch/TransitionTask | `decision.applied` :614，`task.{task_id,from,to}`；Dispatch 另有 `attempt_id`，同事务 lease_task 创建 PREPARED |
| P15 | `rounds.rs:239/:344`，schedule_round | `schedule.round` :375，`promoted[]`→READY，所选 `task_id`→LEASED、`attempt_id`→PREPARED；waited/rejected 不代表转换 |
| P16 | `rounds.rs:627` hold_dirty，调用 :118 | `need_decision` 由 `need::task_event` :611 构造，`task_id/reason=dirty_workspace`→BLOCKED，paths 仅诊断 |
| P17 | `drafting.rs:235` dispatch→lease_task | `spec.draft_dispatched` :247，`task_id`→LEASED、`attempt_id`→PREPARED |
| P18 | `draft_approval.rs:165` move_task，调用 `drafting::completed` :387 | `spec.draft_completed` :386，`task_id`→IMPLEMENTED；随后 `question.asked{reason:spec_approval,task_id,attempt_id}` 不使 Task BLOCKED |
| P19 | 同一 sink，`drafting::blocked` :446 | `question.asked`（`need.rs:501–507`）`reason=draft_question,task_id`→BLOCKED。可能先发 plan.write_violation/plan.write_observation_failed；这些诊断本身不再转换 |
| P20 | P18/P19 全部调用者 | `completion.rs:136/:140/:163`；`runner.rs:1618`；`reconcile.rs:414`。drafting::ask :419–434 始终补 task_id/attempt_id；GAP-01 在该字段闭包上已解决 |
| P21 | `draft_approval.rs:185/:187/:188` answered；spec.rs :225/:262/:467 调用 | `question.answered` :198，`reason=spec_approval,exit=draft,task_id,choice_id`；reject→READY，approve/approve_and_build→ACCEPTED（同事务中经 VERIFYING），不能套普通 run 回答规则 |
| P22 | `draft_approval.rs:223` retry；`questions.rs:828` DraftQuestion 分支 | 同事务先 `question.answered{reason:draft_question,subject:run,exit:draft}`（其 task_id 可以 NULL），再 `spec.draft_note` :231–232 的明确 `task_id`→READY；不得由缺 task_id 的回答猜身份 |
| P23 | `runner.rs:924` received repair refusal | `attempt.moved`→CANCELLED，随后 `runner.refused` :909 的 `task_id,reason=repair_refused`：仅旧 LEASED/RUNNING→BLOCKED |
| P24 | `runner.rs:1359` running | `attempt.moved` STARTING→RUNNING、`effect.started`、`attempt.tracking` :1387；仅 runner 该路径把旧 LEASED Task→RUNNING。直接 Store::move_attempt 不改 Task；tracking 的 attempt_id 及不可变 Attempt→Task 区分此路径 |
| P25 | `runner.rs:1789` finish_in；finished、completion、spec_review finish 共用 | 成功 settle 且旧 RUNNING、非 consult→IMPLEMENTED；普通 work 有 `task.implemented`（attempts.rs:572）但该事件在普通 move_attempt 中也可产生；不能单凭其名字宣称 Task 必改。commander 不发 task.implemented，须核对其 settle 来源和同提交事实 |
| P26 | `runner.rs:1796` finish_in 的 draft gate retry；received :846 | `attempt.moved`→CANCELLED、`spec.draft_start_refused{attempt_id,proof:not_started,refusal}` :857；retry_draft 且未取消/非 unknown→READY |
| P27 | `results.rs:323/:324` candidate acceptance | `candidate_ready` :332 的 `task_id`→VERIFYING，折叠同提交 RUNNING→IMPLEMENTED→VERIFYING，不能止于 task.implemented |
| P28 | `spec_review.rs:536` end_task；record :495、ended_without_report :635 | `spec_review.reported` :501 的 attempt_id→Task，或 `spec_review.ended` :641 的 task_id；旧 IMPLEMENTED 才经 VERIFYING→ACCEPTED；重复报告无新转换 |
| P29 | `retry.rs:108` fail_task，runner finish / reconcile 调用 | `supervisor.turn_failed` :100，task_id→CANCELLED；binding 诊断不另改变 Task |
| P30 | `retry.rs:263` fail_task，runner finish / reconcile 调用 | `task.retry_scheduled` :158→READY；`task.blocked` :237→BLOCKED（可能同时 need_decision）；明确 task_id。consult exhausted 分支交由 consult terminal sink |
| P31 | `retry.rs:650/:706` pace | `task.unblocked` :656→READY；`task.blocked` :712→BLOCKED；role/vacancy 等为原因，不以 role 猜身份 |
| P32 | `retry.rs:1181` repair_in；公共 request_repair :1052；completion :419/:749；closing :1249/:1513/:1655 | 拒绝事件 `need_decision` :1144–1167 含 task_id/reason/action_id/count/limit，**不含 request.hold**。hold=false 且旧非 BLOCKED/ACCEPTED/CANCELLED→BLOCKED；hold=true 不改。公共 API 的两种合法输入产生同一事件却不同状态，见 E.4.4；此行不是已闭合 reducer 规则 |
| P33 | `readiness.rs:527/:556` settle_tasks（settle 调用；runner job :511） | `task.blocked` :532→BLOCKED；`task.unblocked` :560 取明确 `to=PENDING/READY`，不能无条件 READY |
| P34 | `completion.rs:428/:564/:754` verifier/rework/correct_attempt | 分别 `task.reverify` :435、`task.rework` :571、`task.protocol_correction` :761，明确 task_id→READY；repair 拒绝走 P32 |
| P35 | `completion.rs:835` block；decide :788、refusal_holds :813 调用 | `need_decision` 明确 task_id 与 work reason 或 repair_refused→BLOCKED；纯 Run 的 need_decision 不转换 Task |
| P36 | `verification.rs:625` unknown_effect；runner :1773、reconcile :519 | `need_decision{task_id,reason:verifier_unknown_effect,attempt_id}`→BLOCKED，仅 RUNNING verifier |
| P37 | `verification.rs:1002` refuse；rounds dispatch 与 reports intake | 同提交 message.invalid/outbox、integrity.violation 及 `need_decision{task_id,reason}`；READY/RUNNING→BLOCKED，由 need_decision 唯一归约 |
| P38 | `questions.rs:1000` move_task；task_exit :1036/:1046/:1050/:1053/:1102 与 reverify :1202 | 同提交先 `question.answered` :727；`task_id,subject,reason,exit,choice_id` 决定 Continue/Rework cancel→CANCELLED；continue/rework/redispatch→READY；reverify→VERIFYING 并开下一 round。run 级出口不改 Task（draft 例外见 P21/P22） |
| P39 | `closing.rs:488` reconcile_in superseded verifier | `task.cancelled` :446 的 task_id→CANCELLED；同提交 outbox.dead_letter 不重复转换 |
| P40 | `closing.rs:684/:689` reconcile_in round close | `verification.round_closed` :650，round_id/candidate_id 对应已存在 round 的 tasks.qa/reviewer；仅其旧 IMPLEMENTED→ACCEPTED，source_task_ids 不自动 accepted；published[] 单独见 P52 |
| P41 | `closing.rs:788` standing refusal | `task.blocked` :794 的 task_id/from→BLOCKED，仅 READY/PENDING |
| P42 | `closing.rs:1285` consume failure items | `task.rework` :1291 的 task_id→READY；旧 LEASED/RUNNING 仅 `verification.failures_attached{task_id,state,counts}`，repair hold=true，不在它运行中置 BLOCKED |
| P43 | `closing.rs:1534` exits superseded | `task.superseded` :1540 的 task_id→READY；repair 拒绝走 P32 |
| P44 | `closing.rs:1679/:1748` reverify_source / block_flaky；closing exits :1453/:1476 与 join :500/:563 调用 | `need_decision{task_id,reason:reverify_exhausted/flaky}`→BLOCKED；fields 含 round/join 身份，非来源 Task 不变 |
| P45 | `join.rs:352/:397` join commit | gate refusal 的 `need_decision{task_id,reason:join_gate_refused}`→BLOCKED；成功的 `task.accepted` :401 明确 task_id→ACCEPTED；candidate.accepted 不能代替 Task 事实 |
| P46 | `spec/tasks.rs:118/:120` migrate（spec adoption 调用） | `task.cancelled{task_id,reason:spec_changed,deleted_requirement_ids}`→CANCELLED；`task.migrated` :126 仅在旧 BLOCKED 且原问题为 work/spec_mismatch、writer、非 refusal 时→READY。question_id 可精确引用原问题，普通 spec_id/revision 更新不改状态 |
| P47 | `consult/returned.rs:214` end；finish/recover/sweep 以及 consult/state::move_task :45 | `task.consult_finished` :290，task_id 为 child；actual result 存在→IMPLEMENTED，否则→CANCELLED；status/reason 区分真实结果与 Runtime cancelled。parent_task_id 不变 |
| P48 | `wakes.rs:480/:2208` rearms / withdraw_turn | `supervisor.rearmed` :488 通过 attempt_id 的 Task，仅旧非 CANCELLED/IMPLEMENTED/ACCEPTED→CANCELLED；`supervisor.withdrawn` :2220 明确 task_id，仅旧 LEASED→CANCELLED |
| P49 | `control.rs:228` withdraw（pause_step、blocked_step） | `pause.withdrawn/blocked.withdrawn` :232 与 attempt.moved→CANCELLED；旧 LEASED Task：supervision→CANCELLED，其它→READY |
| P50 | `control.rs:581` finish_cancel | `run.cancelled{state:CANCELLED}` :640；枚举此前本 Run birth，旧非 ACCEPTED/CANCELLED 且非已完成 consult→CANCELLED；prepared attempts 各自 attempt.moved，consult 自己先发 task.consult_finished |
| P51 | `reconcile.rs:514` apply，以及 retry/unknown-effect 替代 CAS | `reconcile.attempt` :536 的 `task_id,task.to`，非 NULL 时执行；attempt.to 由独立 attempt.moved 承担。supervision READY 先转为 CANCELLED 后入 payload。host-start 仍是每个真实 Run 的事件；外层 project reconcile.started/completed 不产生 Task winner |

#### E.4.3 evidence、publication 和未复制列

| ID | 写入与所有入口 | 同提交事件及确定值 |
|---|---|---|
| P52 | `evidence.rs:179/:252` record；writer job :826；app `verify/check.rs:1095/:1268/:1767` 的 check、attempt、pending-record recovery 三入口共用 `Store::record_evidence`（mod.rs:2040，WriterHandle 转发 :1084） | `evidence.recorded` :290，`evidence_id/record_id/attempt_id/check_id/outcome/deferred_rows/rows[]`；candidate_id/outcome 在不可变 evidence 权威行。完整 acceptance 数组按 §3.3 C=1，不能用 frozen spec 过滤 |
| P53 | `closing.rs:537` deferred acceptance INSERT OR IGNORE；reconcile/reconcile_in（Host close、completion、control finish_cancel、recovery） | `verification.round_closed` :650 的 published[] 精确 evidence_id 各 publication 一行；同提交的 round verdict、candidate events 与 task endings 不改变 published 成员身份。晚到 evidence 在 record 时直接 publication，不再补旧 round |
| P54 | `evidence.rs:43` amend | 特意触发 append-only guard 的被拒入口，无成功写入，不产生事实。不能视为第二个 publication producer |
| P55 | 非复制列的写入 | tasks：draft_approval :147/:154、readiness :378、questions :988、retry :137/:249/:643/:699/:1174、rounds :416/:605、runner :917、completion :554/:827、closing :440/:778/:1278/:1672/:1719、verification :617/:946、join :345、spec/tasks :87/:109、attempts :498、decide :698；全部只更新 spec/revision/reason/retry/ranking-policy 字段，复制的 state 变化另在 P14–P51 |
| P56 | Attempt 非复制列的写入 | cancel_requested：commands :471、questions :839、recovery :108、spec/tasks :96；resource_bundle_version：attempts :365；failure_reason：attempts :284；pid/boot/process：runner :1277；prompt/resource：runner :1484。这些不改变 Attempt state/start；不得据其当前值生成历史 winner |

E.4.1 的新建行固定 run_id、role、writer、kind、created_seq；全量 UPDATE 检索没有这些 Task 字段的后续 writer。attempt_id/task_id 亦仅 INSERT 赋值。`started_at` 唯一 UPDATE 在 P11，§3.2 已列 runner 和三个 adapter 的源调用。E.3 的 project-scope 结论不变。直接公共 Store::commit 的调用者若只 CAS 而无可归约事件，与 P32 一样不属于“用 mutable rows 补历史”的许可。

#### E.4.4 历史缺口：CR044-IMPL2-GAP-01（Addendum 5 已裁决，见 E.5）

生产 `Store::request_repair`→RunnerJob::Repair→retry::request_repair→repair_in 是持久化公共入口（mod.rs:1518、runner.rs:455、retry.rs:1046）。从同一真实 scheduler/runner 到达的 RUNNING Task，提交仅 hold 不同的两次请求：hold=false 后 Task=BLOCKED；hold=true 后 Task=RUNNING。两次都只新增同一个 `need_decision`，event_id/run_id/kind/payload 逐项相等：`{task_id:T1,reason:local_repairs_exhausted,fingerprint:F,action_id:same-action,count:0,limit:0,detail:same audited request,run_id:R}`。没有其它同提交事件可以决定新 state。

复现 `retry::tests::cr044_producer_audit_repair_hold_is_not_recoverable_from_events`（本轮日志 `s5-impl2-017-repair-information-gap.log`，exit 0）使用真实 Store；WORLD 仅作既有项目/规格/会话夹具，LEASED/RUNNING 与被审计转换均走生产 API。该用例是信息缺口诊断，不是将错误行为固化为新需求或 reducer 等价 PASS。Addendum 4 明确规定此类情况需 lead 决定 producer payload 修订，因此 Task reducer 的这部分停止，不自行猜 hold、改 producer 或缩小 Store 的合法集合；独立部分继续。建议补明确 Task from/to（未改变则显式空变化），由 lead 决定其历史兼容规则。全生产者逐提交等价测试仍须在该缺口解决后执行，不能由上述诊断测试替代。

#### E.4.5 历史缺口：CR044-IMPL2-GAP-02（Addendum 5 已裁决，见 E.5）

CR044-105 要求不完整生命周期事件为空语义变化，并在原 generation 追完诊断后可服务 H=W；附录 B 的 `TailKind` 却仍从原 `events` 的 `(run_id,kind,seq)` 索引取最新一条，`TailResumed` 固定取前4条。004 未存储生命周期有效性或有效事实的历史。若末尾 `run.cancelled {}` 无效，不能把它解释为取消；若此前有一个有效取消，也不能因为忽略最新条就说没有取消。按当前 SQL 取到无效条后返回503同样不满足105。直接向前逐条跳过可由任意长的无效前缀打破查询预算，新增 validity filter 而无对应索引也没有有界证明；把 `ui_event_index.kind` 改成伪 kind 违反§3.1原 kind不变的决定。

新增红灯 `ui::tests::test_064_01_cr044_malformed_tail_has_no_effect_on_the_previous_valid_lifecycle` 用两个独立 SQLite 库分别覆盖“无前序有效取消”和“已有有效取消”，按生产 inserted 路径提交末尾损坏事件，期望保持原语义。`s5-impl2-065-malformed-tail-red.log` exit101，实际 `Busy("index_rebuilding: invalid lifecycle")`。这不是 Task producer GAP-01 的重复：即使源事件已经返回空变化集、基础身份/诊断和水位都正确完成，现有 TailKind 仍无法按获准登记得到最近有效历史值。需要 lead 指定获准的历史表示和有界 SQL/索引修订；本轮不自行增加004表/列/索引或改变原事件 kind。末批诊断的水位/Ready、真正SQL失败回滚、Host恢复等可以独立修复，不能用它们的PASS声称该历史读取缺口关闭。

#### E.4.6 可独立完成的 Task phase 查询

`ui_task::task_phase` 的旧 `spec_review::work_of` 查询没有 H 上界，会让未来的 `spec_review.opened` 把历史 H=0 的 implement 改成 readiness。`s5-impl2-147-task-phase-red.log` exit101 复现；改用附录 B 已登记的 TaskWorkOf/TaskRework，经 ServingGeneration 选代并绑定完整 task_id 与 H，Watermark 亦通过 stmt()。保留 work 的必填字段检查，损坏行不能被解释为 readiness；未解决 E.4.5 所述的完整无效历史表示问题。健康旧代继续服务、缺服务代拒绝、旧 H 不读取未来 work/rework 的产品查询自测通过。N=1000/16000 的 phase helper VM-step 分别为63/63（旧 H）、70/70（deep rework）、48/48（deep readiness），全扫描步数均为0；这是 helper 的预算，不是整个 ui_task winner 查询的预算。

证据 `s5-impl2-150-task-phase-and-guards.log` exit0（17项，含64条登记计划），`s5-impl2-151-task-phase-http.log` exit0（15项）。原 ui_task 七项业务断言保留，SQL夹具补调用生产 inserted 维护身份。登记总数仍64，新增两个 phase StmtId 的源码守卫后覆盖38个唯一ID。ui_task 的三条 Task/Attempt/历史回退 prepare 与 deferred publication helper 仍未改写，不能把该独立修复称为四路由闭合或 Task reducer 等价。自测，非验收；CR保持DRAFT。


### E.5 DC-M4T03S5c / Addendum 5：可判定的生产事实与有效历史

本节覆盖 E.4.4/E.4.5 的等待状态；此前复现与证据保留为历史。实施起点为 `15b8d1981aeec254e3bb1a90b78446b653b5f3c8`，CR 仍为 DRAFT。每个复制值由它自己的提交事件与不可变身份确定，不能通过当前 mutable 行补历史。审计发现缺字段时在生产者追加决定字段，不改变旧字段含义；只有加法字段无法确定值或本 CR 与代码矛盾才停止该部分，并继续独立部分。

- **P32 repair**：`repair_in` 的拒绝 `need_decision` 追加 `task_transition`；实际改变 Task 时为 `{"from":"<旧状态>","to":"BLOCKED"}`，hold=true、已 BLOCKED 或终态时为 null。两种请求的既有字段与权威行为保持。共享 reducer 严格消费该字段，不能从 reason、当前 Task 或 hold 的默认值猜测。
- **旧 repair 历史**：`reason=local_repairs_exhausted/protocol_repairs_exhausted`，或 `reason=reverify_exhausted` 且含 repair 计数 `count/limit`，缺 `task_transition` 时走 CR044-105；空语义变化、诊断包含 source event 与 ambiguity，Task 保持此前派生状态直到下一决定事件。fixture 的 events_by_kind 无该 kind，不更改百万 C5 负载。
- **其它决定字段**：对 E.4 任一 P-row，若相同已有 payload 允许不同复制值，在原生产事件追加明确 `task_transition`（单 Task）或 `task_transitions`（每项含 task_id/from/to），缺失身份时追加 task_id/attempt_id。写端在实际状态转换的同一事务构造这些事实，不让 reducer 从 mutable state 合成。涉及 Attempt started_at 时仍遵守 §3.2 的 write-once 源规则，不修改既有字段含义。具体补充与对应 P-row、真实 Store 红绿证据必须随实现列明。
- **effective**：004 的 ui_event_index 新增 NOT NULL 0/1 `effective`（默认0）；原 kind 不变。同一 reducer pass 在 live/backfill 中先验证/分类，再写该位。损坏生命周期与不可分类事件为0；可解释生命周期为1。不得在查询时扫描无效前缀。
- **查询登记替换**：TailKind/TailResumed 使用 `ui_events_effective_kind_h(run_id,kind,effective,seq)` 的 exact run/kind/effective=1 和 seq≤H seek，绑定调用者的 serving generation；分别 LIMIT1/LIMIT4，源 payload 经 events rowid 点取。TailResumed 保留既有 incomplete 之后的有界顺序语义。无效尾事件不遮住此前有效事实。以下新增登记覆盖附录 A 的旧 Q57/Q58；旧 SQL 保留为历史，不作实施批准。

| StmtId | 身份与范围 | 索引 / 返回界 |
|---|---|---|
| TailKind | i.run_id=?1 AND i.kind=?2 AND i.effective=1 AND i.seq<=?3 AND i.generation=?4；JOIN events e ON e.seq=i.seq；ORDER BY i.seq DESC | ui_events_effective_kind_h；events INTEGER PRIMARY KEY；LIMIT1 |
| TailResumed | i.run_id=?1 AND i.kind='run.resumed' AND i.effective=1 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4；JOIN events e ON e.seq=i.seq；ORDER BY i.seq ASC | ui_events_effective_kind_h；events INTEGER PRIMARY KEY；LIMIT4 |
| ProjectionInsert | 旧12个字段与参数不变，追加 effective=?13 | 单一 generation/source_seq PK；普通 INSERT |

**验证义务**：repair hold=false/true 先红后绿且权威状态不变；损坏尾测试转绿；每个 E.4 P-row 至少被真实 Store 序列驱动一次，每次提交后比较 heads/facts 与权威行，不能把仅展示缺口的诊断算等价通过。完整源验证后才写语义子项、旧断言全部保留、回填与 live 原子性以及 §7 成本义务不变。SQL/迁移、注册计划和 scratch relock 随此次修订更新；分支不批准、不 relock。


#### E.5.1 实施审计追加的决定字段（P11/P24/P25/P35/P40/P46）

| P-row / producer | 加法字段 | 决定的复制值 |
|---|---|---|
| P11/P25 attempts::move_attempt / runner::finish_in | attempt.moved.task_transition 为 null 或 from/to；runner 使用同一 writer 的 move_attempt_with_task 传递本事务稍后实际执行的 Task CAS | 直接 Store/adapter 的 SETTLED 不改变 Task；成功 runner 的 RUNNING→IMPLEMENTED 及 draft retry→READY 可判定；Attempt state 始终只按 to |
| P24 runner::running | attempt.tracking 追加明确 attempt_id、task_id、task_transition（LEASED→RUNNING 或 null） | 区分普通 Attempt RUNNING 与 runner 实际 Task CAS；不依赖调用者可为空的 tracking 对象 |
| P35 completion::block | need_decision.task_transition（实际 from→BLOCKED） | 明确工作 refusal/reverification 决定的 Task CAS，既有 reason 不改义 |
| P40 closing::reconcile_in | verification.round_closed.tasks={qa,reviewer} | 明确结束的 verifier 身份；旧事件以完整 round_id 的 opened event_id 点查，不解析 task_id 后缀 |
| P48/P49 wakes::withdraw_turn / control::withdraw | supervisor.withdrawn / pause.withdrawn / blocked.withdrawn.task_transition（实际 from/to 或 null） | 明确已执行的 LEASED→READY/CANCELLED guard 结果，旧历史仍按已派生 head 与不可变角色应用共享 guard |
| P46 spec/tasks::migrate | task.migrated.task_transition（BLOCKED→READY 或 null） | release guard 的结果在同提交决定，不从后来可变的问题/Task 状态猜原结果 |

这些字段与 P32 使用同一个 reducer；旧 task.implemented 本身不能证明普通 Store::move_attempt 改过 Task。新增 registered `SourceEventById` 为 events(event_id) UNIQUE 的单行点查；`AttemptStartSource` 在既有 started_at 后追加不可变 task_id 列，仍为一个 attempt PK。每次生产者追加字段都保留旧字段及已有行为断言。

E.5.1 的 `EffectiveEventAtH` 以完整 producer event_id（consult 的既有 child_id(task_id,"consult/finished")）定位 events UNIQUE，再按 generation/seq 定位 ui_event_index PK，要求 kind、seq≤H、effective=1，LIMIT1。取消不让错误的 consult_finished 尾行掩盖有效完成事实，也不以默认 kind=work 推断 consult 身份。


### E.5.2 实施中的有界源读取与历史 round 身份

`BackfillSourceNext` / `BackfillSourceAt` 按 events INTEGER PRIMARY KEY seek 只取 seq/run/kind；payload 通过已登记只读 blob 能力分段验证。验证阶段不发布 Task/Attempt/publication，完整源验证后才按原数组的字节位置逐成员应用。同代 pending_key 保存 parser/phase、源 seq/长度、最后成员键或 birth 键、pending Run 的最后键；不会把处理个数用于 shrinking heads。未知正文字符串/数字逐字节验证而不保存全文，UTF-8/escape/number/结构错误成为该源的空变化及诊断。

旧 round_closed 无 additive tasks 时，`SourceEventById` 只取完整 opened event_id 对应的 seq/run/kind，再由 `HistoricalTaskSameSeq` 精确读取该源的两个 birth（LIMIT 3 用于拒绝非二元集合），核对不可变角色 qa/reviewer。其语义仍来自同一个 opened 源的 tasks；不重读可能很大的 opened payload、不猜 task 后缀、不读取可变状态。新的 round_closed 直接携带明确 tasks。

backfill 每批实际 SQLite 派生写入（含 pending/checkpoint/诊断）不超过500、读取与携带字节不超过1MiB；live不使用这些停止条件。旧回填测试的500源事件检查点改为派生写入预算，保留不服务半成品、重开同代续跑、全部历史/诊断最终可见的原行为断言。


### E.5.3 四路由登记读取接线（本轮自测，非验收）

ui_task_in 在调用者读事务内以 ServingGeneration 和固定 H 取 TaskWinnerAtH（含明确 NULL），随后 TaskStateAtH 与 ImmutableTaskMeta 各一次 identity seek，再运行已有的 TaskWorkOf/TaskRework phase 查询。删除三条按 Run 全量加载 Task、Attempt 与未来历史的 SQL。真实 Store repair 后旧 H winner 丢失的红灯转绿；现有重试、并列、未知时间、stray Attempt、phase、事务共享断言保留，查询夹具在 H=0 显式播种派生起始事实，与真实生产者等价测试分开。

Deferred publication 直接使用 EvidencePublishedAtH（generation/evidence_id/seq≤H），不再猜 round1–4 或 task 后缀、不解码整份 published 数组。非标准 round ID 的 publication 红灯转绿；同 H 在发布前后保持一致。删除不再使用的任意 SQL QueryStats 包装入口。四个完整路由源文件、pages 包装层、status_counted/tail_hidden_counted 以及唯一登记 prepare_cached 门面受守卫覆盖；重命名 Connection、动态 SQL、UFCS/prepare_cached 等旧拒绝样本保留。

本轮 098-four-route-green 日志的38项通过。完整 ui_task（非仅 phase）在同 Run N=1000/16N=16000 的旧、深、当前 H 分别均为151/151 VM steps、8/8 statements、0 fullscan；后续 NULL winner 与旧 H 不变均有断言。登记为68个唯一 StmtId，四读取路由守卫涉及39个唯一 StmtId，其余包含 writer/checkpoint 辅助项；不同于旧附录A的60个执行点。后续全回归、Host kill 和正式成本以最终 HEAD 的新记录为准。


#### E.5.4 repair 三分支的旧历史

repair_in 的 Local、Protocol、Reverify 都接受 hold；缺决定字段时不能只诊断 Local。Protocol 同样空变化；Reverify 的带 count/limit 事件是 repair_in 拒绝，与 closing 对其它 source 发出的无 count/limit 的确定 BLOCKED 事件区分。流式验证也保留 count/limit 以调用同一 classifier。本轮117红灯确认旧 Protocol 被错误猜为 BLOCKED；新事件仍完整按 task_transition 处理。


### E.5.5 实施 round 3 的真实 producer、Host 和停止点

`ui::audit::Enabled` 仅在测试启用，在每个实际 Store 提交的原子状态上比较权威 Task/Attempt 和派生 heads、最新 facts、唯一 RUNNING Attempt/时间排名及 Run winner。项目/规格/会话、输入结果工件是显式测试夹具；Task/Attempt 的出生、调度、runner、repair、draft、question、review、verification、consult、supervisor、reconcile 和 spec migration 经生产入口执行。doctor 的隔离 scratch 仍按 P13 排除，不能称为项目 producer 等价证据。

覆盖入口的测试分布：P01/P03/P05/P07/P08/P11/P14–P17/P23–P27/P29–P46/P48–P56 主要在 `ui/producers.rs`；P02/P18–P22/P26 在 `adoption/tests.rs`；P04/P28 在 `spec_review/open/tests.rs` 与 `ui/producers.rs`；P06/P10/P47 在 `retry/tests.rs` 的真实 consult 序列。共同 P09/P12 sink 被这些入口调用。逐提交 oracle 不用手写 mutable Task/Attempt SQL 制造成功路径。下面记录的是 round 3 的公开 P09 反例，**当时全生产者 gate 尚不闭合**；诊断正常退出不算等价 PASS。Addendum 6 已裁决收紧入口，round 4 的拒绝测试与覆盖条件见 E.6。

**CR044-IMPL3-GAP-01（P09，round 3 历史；Addendum 6 已裁决）：** `Store::commit(Commit { cas: [Task READY→BLOCKED], events: [], … })` 是 E.4 P09 明确保留的合法低层能力。实际诊断：先真实 import_plan，seq=1；公开 CAS 成功后 seq 仍1，权威 Task=BLOCKED、derived head=READY。该提交没有 payload 可追加决定字段。自动产生一个新的状态事件，或拒绝既有合法 Commit，均涉及当前事件/入口语义，而不是给现有事件添加字段；DC-M4T03S5c rule1 与 E.4 P09 在此冲突。依 rule5 只停止这个入口的等价闭合，交 lead 决定，其余实现继续。没有增加 mutable-row fallback、伪造事件或缩小 Store 合法集合。诊断日志 `s5-impl3-139-p09-evidence.log`；诊断测试明确命名 information_gap，不充当验收证据。

Host 故障夹具的 plan、consult、candidate、verifier、publication、单 Task question-cancel 和 Run cancel 均通过实际 Store 入口生成。它含三个大 plan（120/240/241 Task，标题5000字节）、601 deferred publication、ACCEPTED/CANCELLED 成员、完成的 consult、RUNNING Task。回填按不可变 birth group 也可提前让出一个子批（仍受500派生行/1MiB上界约束），持久键停在最后已处理成员，下一批由 SameSeq/Page 精确恢复。覆盖 publication phase、同 birth_seq 中间及 birth_seq 切换；真实 Host 每个子批提交前后 SIGKILL，并逐表与不中断结果比较。独立协调子例在回填尚未 ready 时提交 Pause，要求持久202；协调延迟仅在测试 fault hook 中，不作为性能样本。

成本探针区分真实产品 Store/Host 与合成的项目、Task 描述及结果工件，未启动 live agent。事务 BEGIN→COMMIT、COMMIT→快 SSE、HTTP 控制回复与 writer submission→持久回复分别采样；后者包括排队及执行，不含 HTTP 序列化。`FaultHooks::answered` 默认空实现，只给测试观察既有 writer 提交时间戳与回复时长，不能改变结果。逻辑写行在独立额外样本通过 SQLite triggers 实测，不混入20个时长样本；Linux write_bytes 仅是同进程（含控制与 Host 背景）总写入，不能宣称隔离的物理归因。最终 release 日志、100k 与 reducer-heavy 回填样本及明确剩余事项写入本轮恢复工件；本节不预先声明成本达标或 v1 验收。

四路由源码守卫追加 Connection 的参数/别名/transaction 传递闭包：未登记的外部 helper、函数指针、任意 execute/execute_batch 均拒绝，保留已登记 statement 执行与既有 BEGIN/COMMIT/ROLLBACK。151 为外部 helper 漏检的真实红灯，163 的9项登记/守卫测试通过（68条计划）。成本另有仅一个 Store 源事务、无 Host/background/并发控制的独立触发器计数，按表记录派生写行与同事务源事件数；它不提供时长结论。


### E.6 Addendum 6：公开 CAS 边界与 P09 闭合条件

本节按 lead 对 `cef13f30` 的裁决覆盖 E.4 P09 的旧低层能力描述；CR 保持 DRAFT，不修改协议、AC、门槛或分支 baseline。

| `Change` | 公开 `Store::commit` | Appendix E 分类依据 |
|---|---|---|
| `Task(to)` | 整个 Commit 在进入 writer 前返回类型化 `UnauditedStateChange { id, change }`，有无事件均拒绝 | 改变 P09/P14–P51 的 Task state；这是 `ui_task_heads`/`ui_task_facts` 和 Run winner 的决定输入，必须由已审计 producer 携带决定事件 |
| `Run(to)` | 保留原有合法性检查与写入行为 | 只改 runs 的 state/revision/resume_state，附录 E 不复制这些字段；winner 由 Task/Attempt 事实决定。其既有 finish/supervision 副作用仍走原内部 producer 与同事务事件 |
| `Unblock(to)` | 保留原有合法性检查与写入行为 | 只改 Run state/revision/resume_state 及 blocker 字段，不改变附录 E 的复制值；不等同于 Task 解阻塞 |
| `Touch(entity)` | 保留原有合法性检查与写入行为 | 只增长 revision；附录 E 不复制 Run/Task revision，Attempt/Input 无 revision 的既有拒绝仍保留。`Touch(Task)` 不改变 Task state 或排名 |

入口直接穷尽匹配全部 `Change` variant，无 `_` 兜底；新增 variant 必须重新分类。Task CAS 的拒绝先于队列提交，整个 Commit 不得先执行前面的合法 Touch、事件或 outbox。没有 `cfg(test)`、debug/release 例外，没有新增测试专用放行入口。E.4 的已审计生产者仍直接调用原内部 `writer::write` 等路径，本轮不改其生产状态机。

P09 的原 information-gap diagnostic 替换为 `test_064_01_cr044_p09_public_task_cas_refused_without_writes`。真实 `Store::import_plan` 产生 READY Task 后，对每个目标 Task state 分别提交纯 CAS 和带前置 Run Touch/事件/outbox 的混合 Commit；检查类型化错误、writer 事务开始次数为零、seq 及完整权威行/派生 heads/facts/outbox 不变。再验证 `Touch(Task)` 仍只增长 revision。基线 `cef13f30` 的红灯是原实现接受 Task CAS 并返回 `Committed { revisions:[1], event_seqs:[] }`，不是编译或夹具失败。

全工作区 src/tests 的公开 `Store::commit` 调用审计和逐调用处置保存在本轮 `s5-impl4-caller-audit.md`。生产调用均为 events-only，无需新增 Store 方法。测试迁移保留原行为断言：

- `m3t10_fixes/r7::test_023_01_m3k602_real_task_cancellation_still_ends_consult` 改经真实 `Store::decide(TransitionTask::Cancelled)`，保留 consult 恰好关闭一次、取消原因、预算释放、wait/anchor 断言。
- `m3t10_fixes/dc4::test_023_01_dc4_m3k502_finished_child_rejects_commander_and_direct_moves` 对原来三个目标状态逐一经真实 decision producer 验证 `IllegalTransition`，另验证公开 CAS 的新类型化拒绝；原完成状态、重新调度与 closure 断言保留。
- `persistence::tests::an_illegal_transition_is_refused_and_writes_nothing` 的两处 Task 调用，以及 `blockers_survive_a_pause_and_hold_back_work` 的两处 Task 调用，直接调用已有内部 `store.writer.commit`。它们验证 writer 自身的 Task transition/blocker 和 revision 规则，并非通过公开 CAS 播种下游测试；必须保留非法转换的具体拒绝及允许转换成功断言，不能以入口的一律拒绝代替。这没有新增任何测试专用 API 或绕过分支。

覆盖统计仍逐项绑定实际执行：P01–P56 的既有真实 producer oracle 保留，P13 继续明确排除项目外 doctor scratch；P09 只有上述拒绝测试与相关 producer 回归通过后才计为闭合。登记语句和四路由 SQL 本轮不变；注册、守卫、计划测试数量由最终执行工件报告。自测，非验收。

本轮 `011` 为真实拒绝红灯，`027`/`033` 为 debug/release 拒绝绿灯，`029` 的69项 writer/producer/register 回归及 `030` 的5项 consult 回归通过。P09 据此计为公开入口拒绝闭合，不计作一个成功写入的 producer；最终全工作区回归与逐 P-row 覆盖绑定本轮提交后的工件。注册68、四读取路由守卫使用39个不同 StmtId、执行计划实测68（`029`）。这些都是开发自测，不是独立验收。

### E.6.1 COST-01：601 publication 的既有 round-close 成本归因

Addendum 6 要求先归因再决定是否修改。本轮从 `cef13f30` 创建未提交的 measurement-only scratch，在同一 release harness、同一 ext4 TMPDIR 上比较 live UI 开启和仅 `VerificationReconcile` 的 `ui::inserted` 调用关闭；源事务、权威写入、事件、601 publication 成员及全部原断言不变。scratch 的 rusqlite trace/profile 逐 SQL 计时不进入产品构建。每组20个时长样本，随后一个带计数 trigger 的样本只计写行、不混入时长。真实 Store/Host 执行，项目描述和结果工件为合成夹具；未启动 live agent。

`013`/`014` 两组 profile 均退出0。以下为20个 round-close 的逐语句累积时间（SQLite profile 毫秒精度），不是 p95：

| 语句 / 既有调用处 | 调用次数 | UI 开启 ms | UI 关闭 ms |
|---|---:|---:|---:|
| `closing::ac_rows`：acceptance_results 每行相关子查询遍历 `verification.round_closed` 的 `json_each($.published)`；由 classify_round 与 join 调用 | 40 | 95869 | 98747 |
| Task consult 存在性 SELECT | 100 | 382 | 394 |
| 带 consult NOT EXISTS guard 的 Task UPDATE | 100 | 377 | 385 |
| COMMIT | 20 | 164 | 150 |
| verifier handoff UPDATE（含历史 reissued 查询） | 40 | 155 | 160 |
| check evidence SELECT（含源事件 payload 点查） | 40 | 73 | 78 |
| 全部 SQL | — | 97166 | 100043 |
| writer job wall time | 20 | 97296.613 | 100172.960 |

`ac_rows` 分别占 SQL 时间98.665%和98.705%。同组带 profile 的 round BEGIN→COMMIT p95 为9763.181/9620.604 ms，PauseRun writer submission→持久回复 p95 为9768.503/9628.490 ms；关闭 UI 没有移除主耗时。该 SQL 在基线 `43a582ef` 与 `cef13f30` 的对应源码片段 SHA-256 相同：`a84b6e803704d75c97c2677a45fe7a0131e02cf42dd380a9800940910129e2a7`（`017`）。601结果的相关 publication 数组查询在每次关闭中执行两遍，随 harness 累积历史增长。归因为既有 round-close 路径，按本轮授权只记录 medium 成本发现，不修改 `closing.rs`、其调用者或 reducer，不宣称 UI 优化收益。无 profiler 的同文件系统配对与最终 HEAD release 成本另绑定 `s5-impl4-cost-attribution.json` 及最终成本工件；最初使用 tmpfs 的基线复现不充作严格配对差值。

两组 profile 各42次 PauseRun 均为202，未观察到503，包括等待超过默认5000 ms `busy_timeout` 的样本。既有 writer 的 send_timeout 限制队列满时的入场等待，SQLite deadline 限制锁等待；已进入 urgent 队列的请求随后等待完成回复，并不因前一长事务占用 writer 超过 busy_timeout 自动503。`DB_BUSY` 仍映射可重试503，队列满/数据库锁测试照旧保留；本结果仅说明本负载实际走到的路径，不能替代 REQ-062 验收或宣称任意负载永不503。

CR044-401 的 live 同事务原子性、无成员上限、不得套用回填限额均保持。没有新增性能阈值，没有放宽现有成本断言；独立 QA/Review 和 lead 的百万事件 C5 仍分别执行。
