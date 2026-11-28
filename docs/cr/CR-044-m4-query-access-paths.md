# CR-044 · M4 查询路由的 identity access paths

ID：CR-044
状态：DRAFT
批准人：未批准；提交 CTO 与独立 Review
日期：2026-11-28
关联：REQ-064 / AC-064-01，M4-T03；REQ-010 / AC-010-01 的 M4A-002；CR-028 §2、§5.1、C5；DC-M4T03S5a / DC-M4T03S5b

## 1. 范围、来源与停止点

本稿只设计访问路径，不实现路由、不修改锁定文件、不冻结 candidate、不提交验收记录。查询登记严格绑定 `cc855cb9b0717bdda8dfabdea9ae8f45028c534d`、branch `task/M4-T03-queries`，该提交 `contracts/requirements.json` 的 SHA-256 为 `2b2bc4195223510207b4e68711fe1b8df6e76b3446051a53b26dcec4a7eff700`。文中的文件行号均属于这个提交，另标 `main` 者除外。全部实验是 **自测，非验收**。

同一类问题已出现三轮：101/102 是整段历史加载；300/301/400/401/403 把线性工作藏到 SQL 或 helper；500/600 是按 Run/kind 的末 16 条截断身份，501 是 session union 内扫描，502 是按 candidate 过滤 INVALID 时遍历 PASS evidence，503 是窗口终点未绑定 H。DC-S5a 要求测量整个请求的 VM steps；DC-S5b 进一步要求每条语句登记、精确 identity seek、固定 H、注册缓存及 plan assertion。fix round 3 在 `cc855cb9` 已处理 501/503/504 与计数器问题，500/502/600 和 ui_task 仍按 rule 2 停止。本稿不重新宣称那些历史自测为本轮结果。

绑定的只读来源是 lead 的 `dc-m4t03s5a.md`、`dc-m4t03s5b.md`，两份 round-3 review、fix3 final，以及本工作区 `s5-fix3-design-blockers.md`。本次保存其读取输出于 `.hoh-dev/self-tests/m4t03/cr044-context-reviews.log`。未使用其它会话的实验作为本次测量。

**新发现的设计边界必须保留：** `evidence_page.rs:512` 按 evidence identity 读取全部 acceptance rows，没有固定数量上限；`EvidenceItem.results` 是整数组，TEST 过滤和 stale/orphan 计算也依赖整个数组。只加索引或偷偷 `LIMIT 500` 会遗漏结果。本文给出分页 SQL 的实际计划，但不把截断视为修复；完整 continuation、TEST membership 与诊断聚合的响应设计必须先由 CTO 确认。若改变既有 AC 的意义，则不是 CR-003 D1，必须停止应用并交所有者。本稿保持 DRAFT，不授权这项语义变化，也不授权带缺口的全路由实施。

## 2. 登记边界与判定

登记覆盖 `input_page::{query*,has_earlier_birth_event,reconstruct_input_at_h,latest_run_kind_for_input}`、`timeline::{query*,validate_cross_run,fetch_window}`、`evidence_page::{query*,fetch_acceptance_rows,evidence_visibility_at_h,lookup_candidate_frozen_seq,is_deferred_evidence_published_at_h,run_spec_at_h,current_candidate_at_h,reconstruct_candidate_state_at_h}`、`ui_task::{ui_task,ui_task_in,task_phase}` 以及以下传递 helper：

- `ui::status_counted`、`ui::tail_hidden_counted` 的 `latest_kind` closure；它们全部转到 `query_sql::stmt`。
- `spec_review::work_of`；本路由只调用这个函数，没有调用 `spec_of` 或其它 spec-review 写入/调度函数。
- `commands::max_seq`。
- `pages::QueryStats::{query_row,query_row_optional,registered_row,registered_row_optional}`、`query_sql::{fixed_paths,timeline_paths,kind_sql_sets,stmt}`；通用封装不产生另一条 SQL，登记其实际参数 SQL。`kind_sql_sets` 由 `ProducedEventKind::ALL` 生成的完整 SQL 在附录中展开。
- `child_id`、cursor 编解码、`skills::phase`、`candidates::apply_transition`、`recovery::judgment`、时间解析和公开文本函数不执行 SQL。`Reader` 的入口 `mod.rs:3088–3131` 直接转发这四个 read-model，没有另加 SQL；`Reader::with`（:2582）只是 closure 包装。writer、migration 是实验建库路径，不属于 read-model 的传递 helper。

按执行点计 **60 项：52 项 SELECT、8 项 BEGIN/COMMIT**；复用 SQL 的不同定义点保留，不以文本去重掩盖出处。BEGIN/COMMIT 的 `EXPLAIN QUERY PLAN` 无数据访问节点，标作 N/A；没有把它们算成缺索引。12 项现有 `StmtId` 加 48 个 inline literal 来源点构成这个登记。其中 **16 项 BLOCKED，3 项 watermark 可用现有 schema 改写，其余 41 项可服务（含 8 项事务控制）**。完整 SQL、用途、精确键、上限、实际 plan 和处置均见附录，不只列出已知 finding。

“可服务”指 SQLite 工作与身份语义都满足 DC；`SEARCH run/kind` 并不能证明 input/task identity 被保留。固定 2/4/8 个 exact event IDs 后的排序是有界排序；6 个各有固定 W 的 UNION 子窗口也允许排序其固定集合。`max(seq)` 的现有 MIN/MAX 优化只有 `SEARCH events` 的计划文本，改用既有 `Watermark` 语句即可得到明确 rowid seek，不需要新 schema。`H == current_max` 的 mutable shortcut 无论 plan 多快都删除。

## 3. 最小身份扩展

### 3.1 扩展同一个 generation-scoped projection

在 `ui_event_index` 增加 `input_id`、`task_id`、`candidate_id`、`kind`。值来自事件的明确字段，必要时按事件 schema 从嵌套字段取值，不能反解或匹配 `child_id` 前缀。`child_id` 缩短 parent 的长度依赖 suffix 长度，家族成员不保证共享前缀；DC-S5b rule 3 的前缀建议在此明确改为 exact identity column seek。

索引采用 `(generation, identity, kind, seq)`，把 generation 放在 range 前。若沿示例把 generation 放在 seq 后，积累多个 generation 时可能在 range 内过滤旧 generation；本稿在等值前缀中先隔离 generation。可选 identity 用 partial index 排除 NULL，避免给普通日志增加三个无用索引项。`kind` 是原事件种类，**不是 class**，集中查询时分类规则不变。

四个 read model 均在同一个读事务取得已 ready 的 generation，检查 H≤indexed_through，后续 identity SQL 全部绑定该 generation。evidence 当前 `:157` 验证 cursor 时硬编码 generation=0、ui_task 当前没有 generation lookup；依赖新投影后必须接入已有 `IndexStatus`，evidence cursor 改绑定真实 generation，重建沿既有 410 CURSOR_EXPIRED/顶层 snapshot_watermark 契约，rebuilding 沿 503 DB_BUSY。不能在旧 generation 缺身份列时回退扫描，不能把旧0 cursor 当成新投影的有效游标。这里复用已登记的 IndexStatus，不新增无登记 SQL。

input 的 accepted/queued/public/rejected/reserved/released 都用同一 exact input/kind 模板；状态事件的 deterministic exact event_id 查询仍可保留，但删除按 Run/kind 邻居查找的 fixture fallback。有效的非 canonical event_id 也必须从 payload 的 exact input_id 找到。Q10 的 project-scope 行保留原 `run_id=NULL`，读取后在至多一条结果上验证 payload.run_id；`input_id` 是项目库内唯一身份，不能跨 Run 复用。保留 terminal 前的 `upper_bound=min(H,first_terminal_seq)`；每种事实独立 `LIMIT 1`，排序至多固定种类数的结果。未知/损坏身份不能猜成另一个输入。

500/600 的两个 reservation/release seek 对所有 H 使用相同 SQL：`input_id = ? AND kind = ? AND seq <= H ORDER BY seq DESC LIMIT 1`。它们返回 immutable source seq，由既有状态转换规则合成状态。删除 `input_queue` 当前 reservation shortcut，旧 H 与当前 H 不分叉。

502 增加权威表索引 `evidence(candidate_id,outcome)`：证据在 evidence.rs:179–190 的权威行中直接绑定 candidate_id/outcome；:290–299 的 evidence.recorded 虽有 outcome/evidence_id，却不携带 candidate_id，:301–309 的 integrity.violation 仅条件发出，不能当作所有 INVALID 的统一候选事实。因而该复合身份事实只在 evidence 行直接完整，不能在 backfill 中编造 candidate invalidation event；相较再加 outcome 投影列并对每条 evidence 额外连接权威行，一个权威复合索引更小。SQLite 普通二级索引的隐含 rowid 排序使 exact candidate/outcome 的第一条 INVALID 可 `LIMIT 1` 取得，再以 `child_id(evidence_id,"evidence")` 的**完整** event_id 检查 seq≤H。不加 `evidence_id` 作 rowid 前的第三索引列，否则无法保证 rowid 顺序。INVALID evidence 只经共享 `CandidateTransition::InvalidEvidence` 生效，REJECTED 的 veto 规则不改。整个 candidate 状态重建对所有 H 调用，删除 evidence window 的当前 H mutable-state shortcut；缺 immutable freeze fact 不冒充历史状态。

`verification.round_opened` 的 fallback 改为 exact candidate/kind/seq 的第一条；`work_of` 改为 exact task/kind 且 seq≤H 的第一条。`task.rework` 改为 exact task/kind 且 seq≤H 的一次 seek。现有 run/kind 的 freeze/spec 生命周期查询本身有准确 Run 身份，可以复用；当前 candidate 的无 freeze event 回退不能用 mutable row 的 created_at 声称 H 可见。

完整 helper 核对还发现 `evidence_page.rs:595–605` 通过 task_id suffix 推导 round，失败时只猜 round 1..4；`:618` 虽然是唯一 event_id 点查，仍无法证明查到了该 evidence 的 round，且 `published[]` 的解码量随成员数增长。增加同 generation 的 `ui_evidence_publications(generation,evidence_id,seq)`，把 `verification.round_closed.published[]` 的每个 exact evidence_id 作为重建子身份；查询 exact evidence_id、seq≤H、LIMIT1。这是一个事件包含多个 evidence 的必要 fanout 投影，不在权威 evidence 行上制造 publication 真值。回填与 live 共用提取，和 task fanout 使用同一个子断点机制。此项纳入阻塞登记，不能因主查询已有 UNIQUE index 而漏报。

### 3.2 ui_task：有界任务页、历史状态与历史首选任务

仅加 `(tasks.run_id,state,started_at)` 不能回答历史 H；依次遍历所有 task 再作 winner 比较也违反 DC。`plan.rs:245–312` 的 `plan.imported.tasks[]` 一事件可创建多 Task，`verification.rs:216–246` 同样一次生成多个 verifier Task；`tasks.created_seq` 是 Run 内顺序号，不能当成 `events.seq`。因此增加 **可删除重建的** `ui_task_facts` 子投影，并保留一事件一行的 `ui_event_index`，避免 timeline 重复。三个辅助表全部属于同一 generation，不新增权威真值：

1. `ui_task_facts(generation,task_id,seq,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns)`：一个源事件影响多 Task 时每个 task 一行；同一事件同一 task 只写最终事实。`birth=1` 只出现在真实创建事件。`running_count=2` 明确定义为“至少 2”，只作唯一性判定。
2. `ui_attempt_heads`：backfill frontier / live writer 的工作状态，主键 generation/attempt_id；索引 generation/task_id/state/attempt_id。每次修改一个 Attempt 后查询该 task 的 RUNNING attempts `LIMIT 2`，完整区分 0、1、≥2。不会拿截断集合选最新 Attempt。
3. `ui_task_heads`：同一 frontier 的 task 状态与排名键；索引 generation/run_id/state/known DESC/started_sec DESC/started_ns DESC/task_id。这里只在 **writer/backfill** 中读首名，query route 永不读取 heads。

每个涉及 task/attempt 状态或出生的源事件在同一事务更新 heads 和 task fact，然后将 Run 的首名（可为 NULL）写入该事件的 `ui_event_index.winner_fact=1,winner_task_id`。新增 `(generation,run_id,winner_fact,seq) WHERE winner_fact=1` 索引。查询 `ui.task` 在 H 下只读取最后一个 winner fact，再按 task identity 读一条 task fact、元数据、work_of/rework。没有 winner 是 null；有明确空 winner 也返回 null，不能回退到较早非空 winner。事件中的有效 Run identity 必须被解析；project-scope 多 Run effect 不能压成单行，应在实施前为其增加同 generation 的 fanout winner 子行或证明该 producer 不会改变多个 Run 的 task 排名，不能丢身份。 同时不得为 winner 改写 ui_event_index.run_id 的原事件 scope：若 project-scope 事件改变单个 Run 的排名，也需要单独的 winner_run_id 列/索引或同一 fanout winner 子投影。当前 scalar prototype 只证明 run-scoped lookup；完整 producer→有效 Run 映射尚未闭合，因此这项是实施前阻塞，不把 SQL 的恒定 VM 数当成语义完整性的证明。

Run 的任务分页由 `ui_task_facts` 的 birth index 提供固定 k≤500 的身份集合，然后每项 exact task/seq≤H 取最新事实。这是任务枚举与历史明细接口，不用它逐页扫完才计算 `ui.task`。同一创建事件内 task 数可能大，cursor 记录 `(birth_event_seq,task_id)`：先取 **seq 等于 cursor 且 task_id 大于 cursor** 的至多 k 项，再用剩余额度取 **seq 大于 cursor 且 seq≤H** 的项；各分支是独立的准确 seek，不用可能在同 seq 上跳过任意长前缀的 OR/row-value residual。两个窗口合并最多 k，按 event seq、task_id 排序。后续事件不改变旧页、旧 winner 或 next_cursor。cursor 同样绑定 Run/query/H/generation；已存在的 tasks 路由语义和属主不改变，本节定义的是 ui_task 内部可复用的历史身份页。

排名严格保持 M4A-002 / AC-010-01：只有 **Task 在 H 是 RUNNING** 才参加；时间来自它在 H **唯一 RUNNING Attempt** 的 `attempts.started_at`，不是 RUNNING 转换事件时间、Task 创建时间或旧 retry 的时间。已结束 Attempt 从 heads 的 RUNNING 索引区间移出；retry 新 Attempt 未 RUNNING 前不借旧值；两个 RUNNING、零个、缺失或解析失败都为 unknown。按解析后的 UTC `(seconds,nanoseconds)` 降序；同时间按 task_id 的 BINARY 升序；known 优先于 unknown；写入 unknown 时必须把 started_sec/started_ns 都归零，不能留下旧 retry 的排序键；全 unknown 仍按 task_id 升序。不要按 RFC3339 原字符串排序；规范化不同 offset、不同小数位但相同 instant 的测试必须同序。

`runner.rs:941–950` 是本次查到的生产 `started_at:Some` 来源，在 PREPARED→STARTING 写入；`attempts.rs:451` 的通用 COALESCE 更新却没有机械禁止后续替换，`attempt.moved` payload（:535–541）也不含 started_at。因此：新 writer 应把每次实际提交后的 started_at 加入相应 attempt.moved 身份事实的可选 producer 字段（显式 null 与旧记录未提供该字段有别），不通过禁止既有合法更新来改 API 语义；runner 既有单次赋值路径用 invariant test 固定，若未来 producer 更新该值，其新事件必须携带实际新值；旧库 backfill 只在已证明唯一 STARTING 的源事实处按 attempt PK 读取持久 started_at（它在既有生产路径是单次赋值），绝不在查询 H 时读取 mutable attempt row。允许的停机异常夹具在重建前播种这些值，保留 unknown 规则。若旧库实际存在有值被后续覆盖且无历史记录，旧值不可恢复；不得用当前值伪造，应报告完整性阻塞，不能把该兼容性缺口写成 AC 已通过。

Task 生存期 reducer 必须覆盖真实 producer：plan.imported 的 tasks[]、spec.drafting、spec_review.opened、verification.round_opened 的 tasks map、task.consult、supervisor allocation；attempt.created/moved、reconcile.attempt；dispatch/decision.effects、scheduler promotions、task 实现/阻塞/取消/retry/rework/accepted/superseded、consult state/returned 等。现有 ui_task unwind 的十个 kind 不是完整来源表。实施时从生产 state transition 入口共用 reducer，并以真实 Store replay 逐 H 比较；不允许只让实验 payload 的 task_state 充当产品 reducer。fanout 事件的 identity rows 计入每批≤500行/1MiB；断点需持久化 `(source_seq,identity_offset)`，全部子身份完成才推进 indexed_through，winner 对同一源 seq 只发布完整结果，批间让出 urgent controls。

**回填与 live 交错的顺序约束：** identity 四列是无状态字段，live event 仍在提交事件的同一事务写入。新 generation 尚未 ready 时，live writer 不把较新 Task/Attempt 转换提前应用到该代 heads；权威 event 留作同一升序回填的待处理项。backfill 从已提交 frontier 向前处理，目标随已提交上界扩展；只有该代 reducer 已消费到同事务所见的当前最大 seq、且没有 pending fanout，才原子置 ready/active。ready 后每个 live event 在自己的提交事务完成 heads→facts→winner。不能因 identity 行已被 live INSERT 而跳过 reducer，也不能先写错误的 future winner 再对外发布。崩溃恢复从持久子断点继续；同一事务提交 heads、facts、winner 与断点，重试不重复应用。implementation 必须加入回填批间真实 append/kill/reopen 的等价测试；本轮成本夹具在 rebuild 时没有并发 append，未验证这条行为。

### 3.3 acceptance helper 的未决点

附录中的 `AcceptancePageProposal` 使用已存在的 `acceptance_results_evidence(evidence_id)` 加隐含 rowid，严格 bounded；不需要新权威索引。但把它接到现有路由还需要：完整结果 continuation、H 内 deferred publication、TEST predicate 的精确 membership、跨全部结果的 stale/orphan 聚合以及子游标对顶层 limit 的计费。当前响应没有这套协议。不能把 `LIMIT k` 后剩余 rows 丢掉，也不能让客户端循环隐藏扫描后才获得一页。

这是本次完整登记发现的额外阻塞，提出给 CTO 的两条可审查路径是：在已允许的 evidence 补分页范围内设计 additive results PageRef + 精确 TEST/诊断投影，或另开专门 refinement CR。未选择前，此项仍 BLOCKED；本文的条件 SQL 不构成语义批准。若 CTO 判定任一方案会改变 AC 含义，按用户指令停止，不套用 D1。

## 4. 放置：推荐新 004，不改写 003

`persistence/mod.rs:794–803` 编译期列出 001/002/003；`:836–839` 按 `user_version` 跳过 target≤version 的 SQL；`:851–856` 在锁内再检查版本；`:858–869` 检查外键；`:907–915` 拒绝高版本。`schema_migrations` 只有 version/applied_at，没有 SQL checksum；仓库 baseline hash 与数据库迁移记录不是同一机制。原地改 003 后，已是 user_version=3 的库会直接跳过新增列/索引，无法靠 relock 补救。

003 在本次核对的 main 上由 2894d6167d0451656a3a1af470f5c55af728df53 引入；本地 tags 只有 archive 类且没有 tag 包含该提交，当前工作树的数据库路径清单也为空。没有读取主 checkout 的未跟踪数据库、其它 worktree 或 ~/.hoh，因此用户/开发环境是否已有持久 003 库仍为 UNKNOWN，不能把“未找到发布 tag”写成“没有持久库”。M4-T09 已在 main 生产代码接入 003；本轮产品 Store 实验另行生成持久 003 夹具，其执行状态与实际行数以 §6 为准，不代替实际部署调查。采用保守兼容决定：没有足够证据支持“003 从未持久化，故可以原地修改”的前提。选择新 `004_ui_query_identities.sql`，纳入 MIGRATIONS、persistence whitelist 和 baseline 的后续批准应用；本次均不修改。

004 对 rebuildable projection 采用空表换代：将旧 `ui_event_index` rename 成保留的 `ui_event_index_v3`，新建扩展的空 `ui_event_index`，旧的 5 个 named indexes 在旧表上保留，新表同形索引用 `ui4_` 名称，避免在迁移事务中 DROP 大表/重建满表。新增 identity indexes、task facts/heads 都建在空表上。旧 generations 标为旧 access version；开启新 generation 后同一 backfill 同时填旧身份、新身份、task facts 与 winner。索引 ready 之前返回既有 rebuilding 诊断；事务 rollback 保留完整旧结构；旧 binary 拒读 004；普通 reopen 不重复升级或新建 generation。旧投影只在后续明确的有界维护中回收，本稿不授权删除权威行。 当前分支对五个旧 named index 的显式引用仅在 timeline/tests.rs:46–66；本次核对的 main 在 crates/tools 没有这些名字的消费者。实施轮须将该计划测试的预期名称更新为新表的 ui4_ 索引，同时保留原 equality/range/cardinality 断言，不能删除断言来迁就迁移。实际 route 的 TimelineWindow 使用新表同名 automatic PK index，未依赖这五个旧名字。

`evidence_candidate_outcome` 是唯一直接加在已有权威表的索引，SQLite CREATE INDEX 会读取该表；它不是事件回填，但确实例外于 CR-028 :135 的迁移只建空结构文字，不能声称原句未变。下表将这一窄例外单列为待批准条款；不允许在事务中 replay events 或填充投影。它不能隐藏成本，必须计入首次 open/迁移和 C5 的 host-ready≤30s、完整 backfill≤600s。scratch 单独测量建索引成本，最终规模仍需 gate 复验。若不能满足，回到 CTO 设计，不能加长原阈值。

这不违反 CR-028 :133 “不产生…第二次回填”：002→004 在进入 UI backfill 前连续执行 DDL，然后 **一个** event pass 同时产出全部身份；既有 003 升级则是 :135 已允许的 schema 索引版本变化的一次 generation rebuild，不能先构建 003 完整投影再为本 CR 单独扫描所有 events。class 仍查询时计算。多身份 fanout 的子断点是同一次 pass 的续跑，不是新扫一遍历史。

核对 main 的 M4-T09 `ui.rs:69–91`：已经移除了从 mutable `attempts.session_id` 推断历史 identity 的行为；`:103` 仍同事务 INSERT 一条 ui_event_index；`:201` 是现有单次回填的 identity json_object。后续整合必须保留这一修复，在同一个 live INSERT 和同一个 backfill 字段提取/共享 reducer 中加本稿字段，不能把本分支旧 session fallback 带回 main。本稿只通过 git object 读取 main。

本次只读核对的 main 提交 `50d8fd60984866c6ce1e03a283c2b295bfcb11bc` 的 CR-042 已批准预建、来源绑定的百万 fixture；本分支尚无该变更。本稿不撤回 CR-042，也不把 scratch 库当其 fixture。C5、backfill≤600s、两克隆、kill/reopen、host-ready≤30s、总3600s留600s余量仍是门禁；正式执行按整合后的已批准基线。

## 5. 拟议锁定条款逐项 before → after

| 文件/条款 | before | after（仅提案） |
|---|---|---|
| contracts/sql/001_initial.sql | 原字节、权威表定义和索引 | 原字节不变；新 outcome 索引由 004 增加 |
| contracts/sql/002_spec_drafting.sql | 原字节 | 原字节不变 |
| contracts/sql/003_ui_observability.sql | 原字节、8 列 event identity projection | 原字节不变；已有库用 004，不改其版本记录 |
| 新 contracts/sql/004_ui_query_identities.sql | 不存在 | 下方完整 DDL；新增 generation access version/子断点、扩展投影与辅助索引；无权威事件改写 |
| CR-028 §2 :133 的索引最小集合 | ui_event_index 的 Run/iteration/attempt/role/session identity；class 不持久化 | 保留并补 exact input/task/candidate/kind；多 task 事件用同 generation 子投影；class 仍不存 |
| CR-028 §2 :135 的迁移范围 | 迁移事务只建空结构，不在事务中全量回填 | 投影仍只建空结构、禁止事务内 event replay；唯一例外是在现有权威 evidence 上创建 candidate/outcome 索引，扫描/锁等待计入原 host-ready≤30s 与 C5，不增加阈值。若独立 Review 认为此例外越出 D1，则不应用并交所有者；不得把索引工作冒称空结构 |
| CR-028 §2 :135 的断点 | indexed_through 表示已完成 event seq，≤500行/1MiB | 保留；fanout 时加 source_seq/identity_offset，源事件完成后才推进 indexed_through；阈值不变 |
| DC-S5b rule 3 的 child_id range 建议（lead 文档只读） | 用 event_id 家族前缀范围找 reserved/released | 用 exact input_id/kind/generation + seq≤H；完整 deterministic event_id 点查仍允许；本稿不直接改 lead 文件 |
| requirements / acceptance scenarios / OpenAPI / release-policy / checks / task owners | 既定 AC、TEST、门槛、规模和属主 | 全部不变；acceptance continuation 如需语义变更须另决，不能在这里默改 |
| CR-028 M4A-002 / attempt 启动事实来源 | 排名仍取 H 下唯一 RUNNING Attempt 的 attempts.started_at；旧 attempt.moved 未携带该值 | AC/排序意义原文保留；producer 加可选的实际提交 started_at 字段供一次回填与 live 共用，旧数据兼容受 §3.2 的可恢复性审计约束，不能借当前 row 伪造 H |
| baseline-lock.json 与 whitelist | 当前锁定集合 | 只有本稿获批后才添加 004 的 hash/白名单并 relock；本次保持原字节 |

下方 schema 是提案，实验脚本在空 003 上用等价 ALTER 形式加列，未在工作树执行 migration。完整 replacement DDL 和逐条查询/计划由附录列出，避免审批仅凭散文。

<!-- CR044_GENERATED_SCHEMA -->

```sql
-- CR-044 DRAFT: proposed 004; never applied to the source checkout.
BEGIN;
ALTER TABLE ui_index_generations ADD COLUMN access_version INTEGER NOT NULL DEFAULT 3 CHECK(access_version IN (3,4));
ALTER TABLE ui_index_generations ADD COLUMN pending_seq INTEGER REFERENCES events(seq);
ALTER TABLE ui_index_generations ADD COLUMN identity_offset INTEGER NOT NULL DEFAULT 0 CHECK(identity_offset>=0);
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
-- Scratch-only schema prototype. Final 004 creates an empty replacement projection;
-- this ALTER form is applied to an empty 003 before the product writer starts.
ALTER TABLE ui_event_index ADD COLUMN input_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN task_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN candidate_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN kind TEXT;
ALTER TABLE ui_event_index ADD COLUMN winner_fact INTEGER NOT NULL DEFAULT 0 CHECK(winner_fact IN (0,1));
ALTER TABLE ui_event_index ADD COLUMN winner_task_id TEXT;
CREATE INDEX ui_events_input_kind_h ON ui_event_index(generation,input_id,kind,seq) WHERE input_id IS NOT NULL;
CREATE INDEX ui_events_task_kind_h ON ui_event_index(generation,task_id,kind,seq) WHERE task_id IS NOT NULL;
CREATE INDEX ui_events_candidate_kind_h ON ui_event_index(generation,candidate_id,kind,seq) WHERE candidate_id IS NOT NULL;
CREATE INDEX ui_events_winner_h ON ui_event_index(generation,run_id,winner_fact,seq) WHERE winner_fact=1;
CREATE INDEX evidence_candidate_outcome ON evidence(candidate_id,outcome);
CREATE TABLE ui_task_heads(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 task_id TEXT NOT NULL, run_id TEXT NOT NULL, state TEXT NOT NULL,
 known INTEGER NOT NULL CHECK(known IN (0,1)),
 started_sec INTEGER NOT NULL, started_ns INTEGER NOT NULL,
 phase TEXT, PRIMARY KEY(generation,task_id)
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
CREATE TABLE ui_evidence_publications(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 evidence_id TEXT NOT NULL, seq INTEGER NOT NULL REFERENCES events(seq),
 PRIMARY KEY(generation,evidence_id,seq)
);

UPDATE ui_index_generations SET active=0 WHERE active=1;
INSERT INTO ui_index_generations(generation,target_watermark,access_version)
 SELECT coalesce(max(generation),0)+1,(SELECT coalesce(max(seq),0) FROM events),4 FROM ui_index_generations;
INSERT INTO schema_migrations VALUES(4,'2026-11-28T00:00:00Z');
PRAGMA user_version=4;
COMMIT;
```

<!-- CR044_END_SCHEMA -->

## 6. 实验成本与访问计划

<!-- CR044_GENERATED_MEASUREMENTS -->

登记 **60 项，16 项 BLOCKED，3 项可用现有 schema 改写 watermark，其余 41 项（含 8 个事务控制点）访问路径可服务**。这不等于 route acceptance：未注册点仍需统一 stmt，恒定开销也可能读取错误的身份。

实测 SQLite **3.54.1**，由本仓库锁定的 rusqlite/libsqlite3-sys 编译；不是拿系统 SQLite 的 EXPLAIN 冒充产品计划。SQL component 用同一锁定依赖独立解释原 REGISTER 和拟议 SQL；Store 成本探针仅添加到 `git archive cc855cb9` 的独立副本，tracked product source 没有编辑。`cr044-extract.py` 保存 inline SQL，Rust component 直接导出生产 REGISTER 的全部动态 SQL，`cr044-register.py` 逐项核对无遗漏。

成本使用 debug libtest 的真实 `Store::open` / `scratch_task` / `Store::commit` / `debug_rebuild_ui_index`→生产 backfill。每个版本写 100,000 个合成事件、每批500；每条都带 input/task/candidate identity，10% 带合成 rank 变化，同时更新一个合成 Attempt head、做 LIMIT 2 唯一性查询并写一个 publication member，使各新增辅助索引实际承担写入。不是真实 Run/Attempt 全生命周期，不是 live agent。baseline 和 proposed 顺序执行、没有统计置信区间。两个版本均带同一新增字段提取，以隔离 schema 写入开销；所以 delta 不含相对原始代码的 JSON 提取增量，proposed 总时长包含它。

prototype 在既有 INSERT 后同事务 UPDATE 新 identity，再写 task heads/facts/winner；正式设计合并进原 INSERT，实验包含额外 UPDATE 成本，不能据此声称精确的最终 overhead。task_state/started_sec 是成本夹具字段，不是产品 reducer；它只含单 Attempt head、单 publication member 的代表性维护，复杂 fanout、多 Task/多 Attempt 状态转换与真实 producer reducer 尚未做完整成本建模。该限制不能被“上界”一词掩盖：额外 UPDATE 可能高估，未覆盖的工作又可能低估。

| 100k product-writer 合成负载 | baseline | proposed | 差值 |
|---|---:|---:|---:|
| live 写入总秒 | 24.116684 | 31.815700 | 7.699017 |
| live µs/event | 241.167 | 318.157 | 76.990 |
| backfill 总秒 | 12.992704 | 18.056123 | 5.063418 |
| backfill µs/event | 129.927 | 180.561 | 50.634 |
| 按单克隆 1,000,000 event 线性外推秒 | 129.927 | 180.561 | 50.634 |
| DB bytes（保留两代） | 56,942,592 | 91,561,984 | 34,619,392 |

proposed 两克隆只按扫描部分线性相加为 **361.122s**，与 backfill 阶段 **≤600s** 比较；kill/reopen/reconcile、DDL、真实对象与 fanout、锁/噪声准入尚须同次 C5 测量。不能用这个外推判断 gate 通过。正式仍遵守 CR-042/CR-028 的 1,000,000 events、参考 profile、原时限和所有者决定。

在产品 writer 生成的持久 003 库副本上实际执行完整拟议 004：生产 migrate 运行器（含 FK 检验）**0.164780s**；events 前后 **100,000** 行，旧投影保留，新投影0行，user_version=4，foreign_key_check 无行，运行器旧版本检查拒读4。本实验调用原生产 migrate，并验证 FK enforcement 恢复与同版本再次调用不增加 generation；未声称测过完整迁移故障矩阵或真实旧 binary 进程。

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
| TaskWinnerAtH | 22 | 22 | 1.000 | 0/0 |
| TaskWinnerOldH | 22 | 22 | 1.000 | 0/0 |
| RunningAttemptSummary | 22 | 22 | 1.000 | 0/0 |
| TaskHeadWinner | 17 | 17 | 1.000 | 0/0 |
| EvidencePublishedAtH | 20 | 20 | 1.000 | 0/0 |
| Baseline502 | 5027 | 80027 | 15.919 | 0/0 |

全部 **31** 条 proposed lookup 的 N/16N VM-step 比率≤1.5，FULLSCAN_STEP=0，plan 无大表 SCAN/无 TEMP B-TREE；标量 watermark 的 `SCAN CONSTANT ROW` 是一个常量结果，不是表扫描。旧502的比率为 **15.919**，同时 FULLSCAN_STEP 仍为0，说明该计数独自不能证明有界。

N 是规模参数，events 实际为 2N+1（2001/32001），其中 N 条重复 task 历史和一条 INVALID 事件是显式组成；PASS evidence 为 N 条。最终绑定参数见 cr044-component-real-h.log / component-proposed-plans.json，未把 i64::MAX 当作路由可接受的未来 H。初次全历史上界探针另存为 range-max.json。 这组 fixtures 把一个 input 的重复事实、一个 candidate 的 PASS evidence、一个 task 的重复历史和 Run task 数同时扩大；ui_task 含深游标及同一源 seq 中间的 task_id 续页。它证明 SQL 访问路径的 cardinality，不证明完整 route、状态 reducer、HTTP 或 UI 行为；后者必须在实施轮红先完成。

原始数据：`.hoh-dev/self-tests/m4t03/cr044-cost.json`、`cr044-component-baseline-plans.json`、`cr044-component-proposed-plans.json`、`cr044-migration-result.json`。脚本、源文件摘要、命令全文/退出码和日志均保存在同目录 `cr044-*`。下面附录把决定所需 SQL 与 plan 入库，ignored 日志是本地重跑材料，不是依赖其存在才可理解本稿。

权威索引的插入维护另测：两个副本均来自同一个产品 writer baseline 库，唯一 schema 差别是 evidence_candidate_outcome。预置 component 元数据后，各写 20,000 条合成 evidence，500 条/事务、WAL、synchronous=FULL、FK=ON。这里直接执行 SQL 以隔离新增索引维护，不冒充 Store::record_evidence 的完整生命周期或 live agent；插入 EXPLAIN 无读取节点（单 VALUES）。

| authority index 插入 component | baseline | proposed | 差值 |
|---|---:|---:|---:|
| 总秒 | 0.786861 | 0.811576 | 0.024716 |
| µs/evidence | 39.343 | 40.579 | 1.236 |

这是顺序单样本，缓存、分配和其它构建负载会影响差值；不把差值当保证或上界。原始数据 cr044-evidence-cost.json，两个源库保留 100k writer 数据；真实 record_evidence 全路径增量仍需实施轮与 C5/既有回归核对。

<!-- CR044_END_MEASUREMENTS -->

## 7. 资格、不变内容与实施验证

身份字段、可重建投影、索引、准确 H 和访问路径登记属于补齐缺字段/修正规格与实现不一致的 **CR-003 D1 refinement 候选**；所有辅助投影均不成为验收权威，不改变 Rust modular monolith 或单 writer。只有独立 Review PASS 后 CTO 才能按 D1 批准；本 developer 不自签。acceptance 全数组的分页决定、无法恢复的旧 started_at、跨 Run fanout 的完整映射没有被证明时，不得声称“全稿已满足 D1 并可实施”。本稿将这些前提明确留给 CTO，停在 DRAFT。

不删除需求/AC，不降 required，不改 release_targets，不调整 p95、VM-step 1.5×、W、500 描述、256KiB、600s/30s 或任何容量；不变更 owner，不修改既有检查计划、gate 或 baseline。实验 N=1000/16000、100k 只是本轮诊断规模，不替代百万 gate。

实施轮必须红先并保留原断言：

1. register guard 在 `cc855cb9` 对未注册的 SQL 变红；以 AST/所有 SQL API 调用为边界，拒绝 inline prepare/prepare_cached/query_row、动态 format 隐藏语句、绕过 helper；事务控制也有登记但不伪造 SEARCH。声明式清单包含全部 transitive helper 与生产 kind 展开，新增调用点未登记先红。
2. 所有 registered SQL 在产品 bundled SQLite 的 populated 001–004 库断言 named SEARCH、identity 等值前缀、声明的 seq range；拒绝大表 SCAN 和无界 TEMP B-TREE。解释计划里对已截断子窗口的 SCAN/排序单列固定 cardinality 证明。固定集合不能被写成“全 run 有界”。
3. 500/600：≥20 input 交错 reserved/released，目标前后≥16其它事实；长 input/attempt IDs、child_id 不共享前缀；相同 H 在等于当前值和小于当前值时整页相同；terminal 上界、Q10、深页、limit1/500、generation rebuild 与 next_cursor 都覆盖。
4. 502：N/16N PASS evidence 后 INVALID，首条 INVALID 在 H 前/后两边，REJECTED 收到晚到 INVALID 保持 REJECTED；同 candidate 大量 evidence、旧 H 和深游标；计入两个 lookup 及所有 helper，不能只计解码或 FULLSCAN_STEP。
5. ui_task：多 Task 单事件 birth 分页（包括同一 seq 中间续页）；Task state 与 Attempt state 分离；多次 retry、同 instant 不同字符串、同 timestamp task_id 决胜、0/2/>2 RUNNING、missing/invalid、全 unknown、无 RUNNING、晚到 rework/work_of、其它 Run 干扰。逐 H 用真实 Store writer replay 与历史 snapshot 比较，同 H rebuild 得相同事实与 winner。特别验证真实 plan/verification/consult/supervisor producer，禁止仅 SQL 修改当前表来证明重建正确。
6. 成本回归同时计全部 SQL 的 VM_STEP、FULLSCAN_STEP、statement executions/compilations、payloads decoded；N/16N≤1.5×，首屏/深页/limit500；stmt 缓存命中与重新编译计数必须真实。全部执行经现有冻结计划，由 QA/Reviewer 独立判断。
7. migration 001/002/003→004、持久 003 reopen、DDL 故障 rollback、旧 binary 拒读、fanout 中途 kill/reopen、普通重启不增 generation；新旧身份字段同次回填、live/backfill 完全相等；原权威表/事件/hash 不变。C5 按整合后的 CR-042/CR-028 重测，测量不是本稿的推算数字。

## 附录 A：完整旧语句登记（cc855cb9）

<!-- CR044_GENERATED_REGISTER -->

行号是 SQL literal 的起始行；`query_sql` 行号是 StmtId 定义。`schema服务`含身份正确性，不只看是否出现 SEARCH。所有 plan 为本次产品 SQLite 实测；见 `cr044-component-baseline-plans.json`。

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
| Q23 `evidence_page:512` / `crates/hoh-core/src/persistence/evidence_page.rs:512` | evidence的acceptance结果/TEST/stale/orphan | evidence_id→spec_id/ac_id | 当前无界；要求结果子窗口/完整continuation | **BLOCKED** |
| Q24 `evidence_page:553` / `crates/hoh-core/src/persistence/evidence_page.rs:553` | evidence recorded及deferred标记 | 完整event_id | 唯一行，Rust比较seq≤H | **可服务** |
| Q25 `evidence_page:577` / `crates/hoh-core/src/persistence/evidence_page.rs:577` | candidate frozen seq | 完整event_id | 唯一行，调用方比较H | **可服务** |
| Q26 `evidence_page:618` / `crates/hoh-core/src/persistence/evidence_page.rs:618` | deferred verification round publication | 当前round event_id；要求evidence_id membership | SQL单次唯一行；但调用方猜round1..4截身份 | **BLOCKED** |
| Q27 `evidence_page:663` / `crates/hoh-core/src/persistence/evidence_page.rs:663` | H处spec | run_id/kind | seq≤H；DESC LIMIT1 | **可服务** |
| Q28 `evidence_page:676` / `crates/hoh-core/src/persistence/evidence_page.rs:676` | H之前原spec的后继事实 | run_id/kind | seq>H；ASC LIMIT1 | **可服务** |
| Q29 `evidence_page:687` / `crates/hoh-core/src/persistence/evidence_page.rs:687` | spec sha | project_id/revision | UNIQUE1 | **可服务** |
| Q30 `evidence_page:710` / `crates/hoh-core/src/persistence/evidence_page.rs:710` | H处current candidate | run_id/kind | seq≤H；DESC LIMIT1 | **可服务** |
| Q31 `evidence_page:723` / `crates/hoh-core/src/persistence/evidence_page.rs:723` | candidate immutable spec hash | candidate_id | PK1 | **可服务** |
| Q32 `evidence_page:736` / `crates/hoh-core/src/persistence/evidence_page.rs:736` | 无freeze事实的current candidate回退 | run_id | 现created_at/rowid DESC LIMIT1；缺H可见事实 | **BLOCKED** |
| Q33 `evidence_page:747` / `crates/hoh-core/src/persistence/evidence_page.rs:747` | current candidate回退的freeze检查 | 完整event_id | PK1 | **可服务** |
| Q34 `evidence_page:788` / `crates/hoh-core/src/persistence/evidence_page.rs:788` | candidate四种生命周期 | 4个完整event_id | 最多4；seq≤H；排序≤4 | **可服务** |
| Q35 `evidence_page:846` / `crates/hoh-core/src/persistence/evidence_page.rs:846` | round opened fixture fallback | 现run/kind；要求candidate_id | 要求candidate/kind；frozen<seq≤H；ASC k=1 | **BLOCKED** |
| Q36 `evidence_page:874` / `crates/hoh-core/src/persistence/evidence_page.rs:874` | 后继freeze导致supersede | run_id/kind | frozen<seq≤H；ASC LIMIT1 | **可服务** |
| Q37 `evidence_page:891` / `crates/hoh-core/src/persistence/evidence_page.rs:891` | 第一条INVALID evidence | candidate_id/outcome | 要求exact outcome前缀+隐含rowid；k=1 | **BLOCKED** |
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
| Q56 `IndexStatus` / `crates/hoh-core/src/persistence/query_sql.rs:159` | Current generation | rowid frontier | One last-row B-tree seek | **可服务** |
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

处置：索引存在但一条evidence可含任意多AC；AcceptancePageProposal仅条件SQL，响应语义待CTO。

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

每条 SQL 都在 populated proposed schema 上用产品 SQLite 执行并测量。参数中的 generation 为 1，H 测试取真实当前 watermark 2001/32001 或固定100；实际调用必须绑定已校验的 cursor H。`InputEarlierBirth` 的上界传 birth_seq−1；其它 lifecycle 下界由源事实确定，不能照抄实验的0。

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
| TaskWinnerAtH | ui_task:105, ui_task:124, ui_task:153 | `ui_events_winner_h` | one run; historical argmax snapshot; k=1 including explicit null winner | 22 / 22 |
| TaskWinnerOldH | 辅助/边界变体 | `ui_events_winner_h` | one run at fixed old H; k=1 | 22 / 22 |
| TaskHeadWinner | 辅助/边界变体 | `ui_task_head_rank` | writer/backfill only; current generation frontier; k=1 | 17 / 17 |
| TaskHeadGet | 辅助/边界变体 | `sqlite_autoindex_ui_task_heads_1` | writer/backfill exact key; k=1 | 19 / 19 |
| AttemptHeadGet | 辅助/边界变体 | `sqlite_autoindex_ui_attempt_heads_1` | writer/backfill exact key; k=1 | 17 / 17 |
| RunningAttemptSummary | 辅助/边界变体 | `ui_attempt_head_task` | writer/backfill; 0/1/>=2 is complete multiplicity classification; no best among truncated rows | 22 / 22 |
| ImmutableTaskMeta | 辅助/边界变体 | `sqlite_autoindex_tasks_1` | immutable metadata by exact task_id | 17 / 17 |
| AttemptStartSource | 辅助/边界变体 | `sqlite_autoindex_attempts_1` | legacy backfill only; start source restricted to proven single assignment | 13 / 13 |
| CurrentCandidateFact | evidence_page:736, evidence_page:747 | `events_run_kind` | no mutable/no-fact fallback; k=1; absent fact means absent at H | 15 / 15 |
| WatermarkSeek | input_page:119, evidence_page:142, commands:899 | `INTEGER PRIMARY KEY` | max/min optimization made explicit; k=1 | 18 / 18 |
| AcceptancePageProposal | evidence_page:512 | `acceptance_results_evidence` | conditional design only: exact evidence_id + rowid cursor; k<=500; response continuation decision outstanding | 449 / 449 |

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
SELECT winner_task_id FROM ui_event_index INDEXED BY ui_events_winner_h WHERE generation=?1 AND run_id=?2 AND winner_fact=1 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_event_index USING INDEX ui_events_winner_h (generation=? AND run_id=? AND winner_fact=? AND seq<?)
```


### TaskWinnerOldH

```sql
SELECT winner_task_id FROM ui_event_index INDEXED BY ui_events_winner_h WHERE generation=?1 AND run_id=?2 AND winner_fact=1 AND seq<=?3 ORDER BY seq DESC LIMIT 1
```

```text
SEARCH ui_event_index USING INDEX ui_events_winner_h (generation=? AND run_id=? AND winner_fact=? AND seq<?)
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
SELECT state,known,started_sec,started_ns,phase FROM ui_task_heads WHERE generation=?1 AND task_id=?2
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

```sql
SELECT coalesce((SELECT seq FROM events WHERE seq<=9223372036854775807 ORDER BY seq DESC LIMIT 1),0)
```

```text
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SEARCH events USING INTEGER PRIMARY KEY (rowid<?)
```


### AcceptancePageProposal

```sql
SELECT ar.rowid,ar.ac_id,CASE WHEN json_valid(ac.body) THEN json_extract(ac.body,'$.test_id') END,ar.spec_id,s.revision,ar.status,ar.reason FROM acceptance_results ar INDEXED BY acceptance_results_evidence JOIN specs s ON s.spec_id=ar.spec_id LEFT JOIN acceptance_criteria ac ON ac.ac_id=ar.ac_id AND ac.spec_id=ar.spec_id WHERE ar.evidence_id=?1 AND ar.rowid>?2 ORDER BY ar.rowid LIMIT ?3
```

```text
SEARCH ar USING INDEX acceptance_results_evidence (evidence_id=? AND rowid>?)
SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?)
SEARCH ac USING INDEX sqlite_autoindex_acceptance_criteria_1 (ac_id=? AND spec_id=?) LEFT-JOIN
```


<!-- CR044_END_PROPOSALS -->


## 附录 C：同事务投影维护 SQL 与计划

这 10 条是拟议 writer/backfill 维护语句，不计入 baseline 的 60 项 route 登记，也不计入 31 条 read lookup 的 VM 对比。已在 populated scratch 库以同版 SQLite 3.54.1 执行 EXPLAIN QUERY PLAN；INSERT VALUES / UPSERT 没有 EQP 访问节点，如实写为无节点，不能伪造 SEARCH。它们每次给定完整主键、一个 VALUES 行；fanout 的调用次数仍受回填批次上限约束。UPDATE 都有准确键或唯一 active 键。只有计划诊断，未据此声称已实现完整 reducer、事务故障或幂等性。新增 generation 必须显式写 access_version=4，不能沿用迁移兼容旧行的 default 3。

### ProjectionInsert

one source event, same event transaction; unchanged existing identity extraction plus exact new fields。

```sql
INSERT OR IGNORE INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind,winner_fact,winner_task_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,0,NULL);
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

one generation/task/source event final state; fanout counted against batch limits。

```sql
INSERT INTO ui_task_facts(generation,seq,task_id,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(generation,task_id,seq) DO UPDATE SET birth=max(birth,excluded.birth),state=excluded.state,running_count=excluded.running_count,running_attempt_id=excluded.running_attempt_id,rank_known=excluded.rank_known,started_sec=excluded.started_sec,started_ns=excluded.started_ns;
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### PublicationInsert

one exact publication member; not one unbounded published JSON result。

```sql
INSERT OR IGNORE INTO ui_evidence_publications(generation,evidence_id,seq) VALUES(?1,?2,?3);
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### WinnerUpdate

one completed source event; nullable winner retained as a real fact。

```sql
UPDATE ui_event_index SET winner_fact=1,winner_task_id=?3 WHERE generation=?1 AND seq=?2;
```

```text
SEARCH ui_event_index USING INDEX sqlite_autoindex_ui_event_index_1 (generation=? AND seq=?)
```


### GenerationCreate

one new generation; checked successor of registered IndexStatus; never rely on legacy default 3。

```sql
INSERT INTO ui_index_generations(generation,target_watermark,access_version) VALUES(?1,?2,4);
```

```text
(no EQP rows: a single keyed VALUES/UPSERT operation)
```


### GenerationAdvance

one generation CAS; zero changed rows is an integrity/recovery error, not success。

```sql
UPDATE ui_index_generations SET indexed_through=?2,target_watermark=?3,pending_seq=?4,identity_offset=?5 WHERE generation=?1 AND indexed_through=?6 AND access_version=4;
```

```text
SEARCH ui_index_generations USING INTEGER PRIMARY KEY (rowid=?)
```


### GenerationDeactivate

unique partial active index; at most one row; same transaction as GenerationReady。

```sql
UPDATE ui_index_generations SET active=0 WHERE active=1;
```

```text
SEARCH ui_index_generations USING INDEX ui_one_active_generation (active=?)
```


### GenerationReady

one generation; ?2 is same-transaction current max event seq; requires all fanout complete。

```sql
UPDATE ui_index_generations SET index_ready=1,active=1 WHERE generation=?1 AND access_version=4 AND pending_seq IS NULL AND indexed_through=?2 AND target_watermark=?2;
```

```text
SEARCH ui_index_generations USING INTEGER PRIMARY KEY (rowid=?)
```

## 附录 D：004 的每条迁移语句计划

为避免只解释 read SQL 而遗漏迁移 SQL，本次在产品 writer 的 100k events 库副本上再加入 20k component evidence，然后对 §5 完整 004 的每条语句逐条 EXPLAIN 并执行。SQLite 3.54.1；DDL/VALUES/事务的空 EQP 如实保留，不声称其中没有 schema/index 构建工作。CREATE INDEX 的权威表遍历是已列明的迁移例外，不是请求路径允许扫描。SQL 全文按 §5 顺序，原始记录 `cr044-migration-plans.json`。此补充没有重复 C5，也不是新一次 Store 成本试验。

| ID | §5 语句起始 | observed EQP |
|---|---|---|
| M01 | `BEGIN;` | `(no EQP rows)` |
| M02 | `ALTER TABLE ui_index_generations ADD COLUMN access_version INTEGER NOT NULL DEFAULT 3 CHECK(access_version IN (3,4));` | `(no EQP rows)` |
| M03 | `ALTER TABLE ui_index_generations ADD COLUMN pending_seq INTEGER REFERENCES events(seq);` | `(no EQP rows)` |
| M04 | `ALTER TABLE ui_index_generations ADD COLUMN identity_offset INTEGER NOT NULL DEFAULT 0 CHECK(identity_offset>=0);` | `(no EQP rows)` |
| M05 | `ALTER TABLE ui_event_index RENAME TO ui_event_index_v3;` | `(no EQP rows)` |
| M06 | `CREATE TABLE ui_event_index(` | `(no EQP rows)` |
| M07 | `CREATE INDEX ui4_events_run_seq ON ui_event_index(run_id,seq,generation);` | `(no EQP rows)` |
| M08 | `CREATE INDEX ui4_events_iteration_seq ON ui_event_index(iteration_key,seq,generation);` | `(no EQP rows)` |
| M09 | `CREATE INDEX ui4_events_attempt_seq ON ui_event_index(attempt_id,seq,generation);` | `(no EQP rows)` |
| M10 | `CREATE INDEX ui4_events_role_seq ON ui_event_index(role,seq,generation);` | `(no EQP rows)` |
| M11 | `CREATE INDEX ui4_events_session_seq ON ui_event_index(session_id,seq,generation);` | `(no EQP rows)` |
| M12 | `ALTER TABLE ui_event_index ADD COLUMN input_id TEXT;` | `(no EQP rows)` |
| M13 | `ALTER TABLE ui_event_index ADD COLUMN task_id TEXT;` | `(no EQP rows)` |
| M14 | `ALTER TABLE ui_event_index ADD COLUMN candidate_id TEXT;` | `(no EQP rows)` |
| M15 | `ALTER TABLE ui_event_index ADD COLUMN kind TEXT;` | `(no EQP rows)` |
| M16 | `ALTER TABLE ui_event_index ADD COLUMN winner_fact INTEGER NOT NULL DEFAULT 0 CHECK(winner_fact IN (0,1));` | `(no EQP rows)` |
| M17 | `ALTER TABLE ui_event_index ADD COLUMN winner_task_id TEXT;` | `(no EQP rows)` |
| M18 | `CREATE INDEX ui_events_input_kind_h ON ui_event_index(generation,input_id,kind,seq) WHERE input_id IS NOT NULL;` | `(no EQP rows)` |
| M19 | `CREATE INDEX ui_events_task_kind_h ON ui_event_index(generation,task_id,kind,seq) WHERE task_id IS NOT NULL;` | `(no EQP rows)` |
| M20 | `CREATE INDEX ui_events_candidate_kind_h ON ui_event_index(generation,candidate_id,kind,seq) WHERE candidate_id IS NOT NULL;` | `(no EQP rows)` |
| M21 | `CREATE INDEX ui_events_winner_h ON ui_event_index(generation,run_id,winner_fact,seq) WHERE winner_fact=1;` | `(no EQP rows)` |
| M22 | `CREATE INDEX evidence_candidate_outcome ON evidence(candidate_id,outcome);` | `(no EQP rows)` |
| M23 | `CREATE TABLE ui_task_heads(` | `(no EQP rows)` |
| M24 | `CREATE INDEX ui_task_head_rank ON ui_task_heads(generation,run_id,state,known DESC,started_sec DESC,started_ns DESC,task_id);` | `(no EQP rows)` |
| M25 | `CREATE TABLE ui_attempt_heads(` | `(no EQP rows)` |
| M26 | `CREATE INDEX ui_attempt_head_task ON ui_attempt_heads(generation,task_id,state,attempt_id);` | `(no EQP rows)` |
| M27 | `CREATE TABLE ui_task_facts(` | `(no EQP rows)` |
| M28 | `CREATE INDEX ui_task_birth_h ON ui_task_facts(generation,run_id,birth,seq,task_id) WHERE birth=1;` | `(no EQP rows)` |
| M29 | `CREATE TABLE ui_evidence_publications(` | `(no EQP rows)` |
| M30 | `UPDATE ui_index_generations SET active=0 WHERE active=1;` | `SEARCH ui_index_generations USING INDEX ui_one_active_generation (active=?)` |
| M31 | `INSERT INTO ui_index_generations(generation,target_watermark,access_version)` | `SEARCH ui_index_generations<br>SCALAR SUBQUERY 1<br>SEARCH events<br>SEARCH ui_evidence_publications USING COVERING INDEX sqlite_autoindex_ui_evidence_publications_1 (generation=?)<br>SEARCH ui_task_facts USING COVERING INDEX sqlite_autoindex_ui_task_facts_1 (generation=?)<br>SEARCH ui_attempt_heads USING COVERING INDEX sqlite_autoindex_ui_attempt_heads_1 (generation=?)<br>SEARCH ui_task_heads USING COVERING INDEX sqlite_autoindex_ui_task_heads_1 (generation=?)<br>SEARCH ui_event_index USING COVERING INDEX sqlite_autoindex_ui_event_index_1 (generation=?)<br>SEARCH ui_event_index_v3 USING COVERING INDEX sqlite_autoindex_ui_event_index_v3_1 (generation=?)<br>SEARCH ui_iteration_ranges USING COVERING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=?)` |
| M32 | `INSERT INTO schema_migrations VALUES(4,'2026-11-28T00:00:00Z');` | `(no EQP rows)` |
| M33 | `PRAGMA user_version=4;` | `(no EQP rows)` |
| M34 | `COMMIT;` | `(no EQP rows)` |
