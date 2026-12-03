# CR-051 · 决策依据与影响：基线第 39 版的生产者核对与 S5 的读法（C2 收口）

ID：CR-051
状态：APPROVED
批准人：CTO 依 CR-003 D1 预授权（独立 Review 会话 01a2396c-db83-75a1-805d-58a58d9fd37b）
日期：2026-12-02
关联：CR-028 的 C2（§2“决策依据与影响（C2）”，CR-028:115；D 表 C2 行，CR-028:1151），REQ-010 的 C2 behavior 与 AC-010-01 / TEST-010-01，M4-T02 done_when 的 C2 句，CR-043（本 CR 的前一步），CTO 决定 Q8（`.hoh-dev/evidence/m4-t02-prep/cto-decisions-2026-11-27.md`），S5 的主会话记录（`.hoh-dev/m4t02/s5-lead-decisions.md`）；REQ-035 决定 5，ADR-011 §3
基线：从基线第 39 版（main `aac3d6ba`）起草。不改受锁文件，不改 `tests/check-plan.json`，不 relock；不改产品代码与测试（先例：CR-020、CR-034 均不改受锁文件、不入锁）

## 背景

C2 的原文：每项 decision 的依据来自已公开的 basis/reason/note 字段，影响来自已提交 effects；两者分别携带可追溯来源，不把建议或模型预测当已发生效果；任一缺失显示 unknown，unknown 不计 PASS；M4-T02 须逐类核对 decision 的生产者，缺依据或影响生产者的类别经 refinement CR 加法增加可选协议字段及真实生产接线；fixture 只驱动、核对这些生产者，不捏造 rationale/impact。

CTO 决定 Q8 要求先出六类决策的“依据/影响生产者”对照表，再补缺。CR-043 已在基线 `50d8fd60` 上完成这一步：它增加了 request_user_decision 与 create_tasks 的可选 `basis`（1–4096 字符），以及 `question.asked.basis`、答复写出的 `decision.applied.payload`、`decision.rejected.payload` 和 `plan.imported.decision_id`。这些都已接线并有测试，2026-11-28 合入，为基线第 33 版。2026-11-27 的 T02 增量清单与 S5 的主会话记录写在 CR-043 之前，所以 S5 第 A 步在基线第 39 版（其间合入了 CR-044 至 CR-049）上把对照表重做了一遍，看还剩什么。

第一节已逐项写出代码事实与 file:line，不依赖仓库外的文件。起草时的完整对照表（英文工作稿）存于主检出的证据目录 `.hoh-dev/evidence/cr051/c2-producers.md`（不入库，sha256 `b354fd14b3e4943b67ec8e925972598872a1e4b5fc7acfe8764b267f91663666`），先例 CR043-107。在同一提交上重跑了 CR-043 的 8 个生产者测试，作为表中生产者存在且按所述工作的执行证据（见“验证”）。结论是：六类决策都已有依据字段和公开位置，也都有可追溯的影响生产者；不缺生产者，不需要新的协议字段。

还没定下来的，是 CR-043 §四交给 S5 自己决定的几件事：

1. record_assumption 与被拒决策的影响列怎么显示。CR-043 允许“显示该事实本身，或 unknown”两种写法。
2. TEST-010-01 用哪一条真实生产者产生的决策，作为“缺已提交 effects 的决策”。
3. S5 引用的各项影响，用哪些 id 关联到决策。待答复的请求没有 `decision.*` 事件，create_tasks 有次级影响，`run.blocked` 不写来源，这几处都要说清。
4. S5 对生产者还负有哪些义务。

本 CR 把这四件事定下来。它只细化，不改受锁条款。

## 一、对照表（基线第 39 版，摘要）

起草时的完整工作稿见 `.hoh-dev/evidence/cr051/c2-producers.md`（不入库）。下文的行号都指 `aac3d6ba`。“有，可缺”表示字段与生产者都在，Commander 不写时就没有这个键，显示 unknown。

| 类别 | 依据字段与公开位置 | 依据 | 应用（或受理）时提交的影响与生产者 | 关联到决策的 id | 影响 |
|---|---|---|---|---|---|
| dispatch | `note`（schema:1139；protocol.rs:546）→ `decision.applied.payload.payload.note`（decide.rs:535、:620） | 有，可缺 | 同一条 `decision.applied` 的 `task{READY→LEASED}`、`attempt_id`、`lease`（decide.rs:554-556），以及 Task CAS、PREPARED Attempt 与租约（`lease_task`，decide.rs:652） | 同一事件；之后的 Attempt 事件按 `attempt_id` | 有 |
| transition_task | `reason`（schema:1173；protocol.rs:552）→ `decision.applied.payload.payload.reason` | 有，可缺 | 同一事件的 `task{task_id, from, to}`（decide.rs:584） | 同一事件 | 有 |
| transition_run | `reason`（schema:1215；protocol.rs:559）→ 同上位置；`accepted_requirements` 是要过证据门禁的主张，不算依据 | 有，可缺 | 同一事件的 `run{from, to}`（decide.rs:591）；进入 RunResult 状态时，同一提交以 `run.result` 结尾（writer.rs:1925，event_id `<run>/result/<revision>`，不写决策 id） | 同一事件；`run.result` 不作为本决策的影响引用 | 有 |
| request_user_decision | `basis`（schema:1266；protocol.rs:569；CR-043）→ 提问时写进 `question.asked.basis`（outputs.rs:637），答复后另在 `decision.applied.payload.payload.basis`（questions.rs:783-784） | 有，可缺 | 提问（`person`，outputs.rs:602）：`run.blocker_claimed{NEED_DECISION, source: commander:<decision_id>}`（outputs.rs:616）、`question.asked{question_id: <decision_id>, commander_question_id, …}`（outputs.rs:634、:642）；决策行停在 PROPOSED。答复（questions.rs:756-797）：`question.answered`（:727）、`decision.applied{decision_id, kind, answered_by, payload}`（:783）、`need_decision{answered, decision_id}`（:786）、`run.blocker_released{source: commander:<decision_id>}`（:797，blockers.rs:244） | `question_id` = decision_id；声明与释放的 `source` = `commander:<decision_id>`；`decision_id` 键 | 有 |
| create_tasks | `basis`（schema:1287；protocol.rs:575；CR-043）→ `decision.applied.payload.payload.basis` | 有，可缺 | 同一事务的 `plan.imported{decision_id, tasks[…]}`（decide.rs:341 → plan.rs:224、:309）；替补配对：`spec.task_replacements_consumed{plan_event_id}`（spec/tasks.rs:208-209）与 `task.replaced{from, to, opening_id}`（spec/tasks.rs:202） | `plan.imported.decision_id`；`plan_event_id` 等于该 plan.imported 的 event_id；`task.replaced.to` 是该 plan.imported `tasks` 中列出的 Task id | 有（基线第 33 版之前的旧记录没有 `decision_id`，显示 unknown） |
| record_assumption | `basis`，必填（schema:1310；protocol.rs:579）→ `decision.applied.payload.payload.basis` | 有 | 按设计只有 Run revision 的 touch 和它自己的 `decision.applied`（decision.rs:463；decide.rs:612；ADR-011 §3 第 5 条），不改 Task、Run 状态或计划 | 事件本身 | 按设计没有：不需要生产者（理由见决定 2） |
| 任一类被拒 | 被拒提议的 `note`/`reason`/`basis` → `decision.rejected.payload.payload.*`（decide.rs:718、:729、:750；CR-043） | 有（是提议的） | 一般没有：决策行置 REJECTED，恰好一条 `decision.rejected`，不改 tasks/runs/outbox/attempts（ADR-011 §3 首段）。例外：对 wake 的过期答复（reason 为 `STALE_REVISION` 或 `STALE_ROLE_EPOCH`）在同一事务另写一条 `supervisor.retrigger{decision_id, …}`（decide.rs:365-372 → :437-486，event_id `<decision_id>/retrigger`），Supervisor 据此重新唤醒该轮（supervise.rs:127；REQ-021 行为 6） | `decision.rejected.decision_id`；`supervisor.retrigger.decision_id` | 一般没有，不需要生产者；过期答复子例的影响是该 `supervisor.retrigger`（审查 CR051-100） |

`decisions` 表还有另外两处写入，都不是 C2 的决策：`commander_message`（decide.rs:1265；它拒收决策类消息，:1270）和 `stale_commander_message`（outbox.rs:827）。两者记录的是旧 epoch 的 Commander 非决策消息（steer、query、handoff），由前者写出 `decision.rejected`，其中的 `kind` 是消息的 kind，不带 `payload`。

客户端的读法：`/v1/events` 按 seq 发出每条已提交事件的完整 payload（`sse_event_json`，commands.rs:1296）；Workspace 的读者从 seq 0 重放该 Run（hoh-client `tui.rs:138`），所以上表每个键都能在 H 处读到。Timeline 的 `BlockDescriptor`（timeline.rs:860、:934）只有摘要和一个 `decision` 引用，属于 REQ-013，不承担 C2。Workspace 今天把决策事件只画成 `#seq kind`（app.rs:1867），这部分由 S5 实现。

## 二、决定

1. **不新增协议字段，不改受锁文件。** 第一节每一类都有依据字段与真实生产者，影响也都有生产者和可追溯的 id。CR-028 C2 与 REQ-010 的“缺生产者的类别经 refinement CR 加法补齐”这项义务，已由 CR-043 完成，本 CR 不再加字段。S5 实现时如果发现某类缺字段或缺生产者，应停下来另写 CR，不能先接线一个未列出的字段。
2. **record_assumption 与被拒决策不需要新的影响生产者。**
   - 理由：record_assumption 应用时只做记录，ADR-011 §3 第 5 条规定它只有 Run revision+1 与一条 `decision.applied`。被拒决策按设计不应用。给它们加“影响”字段，只会把决策自身的记录或“未应用”换个名字再写一遍。
   - 显示：两者的影响项都显示 unknown，旁边附一句事实说明：“只记录假设，未改 Task/Run/计划”，或“未应用：<reason_code>”。unknown 不计 PASS。
   - 说明的推导（审查 CR051-102）：说明不是影响，只解释 unknown 的原因。它只从该决策自己的事件推出，并带该事件的 seq、event_id：record_assumption 的 `decision.applied` 里没有 `task`、`run` 键（对比 decide.rs:554、:584、:591 与 :612），加上 ADR-011 §3 第 5 条的按类别事实；被拒决策取 `decision.rejected` 的 reason_code。这与决定 3 禁止的“无影响”之类推断不同：说明不声称没有影响，只说明为什么显示 unknown。
   - 被拒决策的例外（审查 CR051-100）：存在同一 decision_id 的 `supervisor.retrigger` 时，它就是该被拒决策的影响，按决定 3 带来源显示；这时该行不显示 unknown。
   - 两者都不能当作“带影响”的正例。被拒决策 `payload` 里的内容是提议，不是影响。
3. **S5 的读法：只按 id 关联，不按相邻 seq、同一提交或 Task id 碰巧相同去补关联。**
   - 决策行的集合有三种来源：
     - `decision.applied` 与 `decision.rejected` 中 `kind` 属于 REQ-035 决定 5 六类的事件；
     - 还没有 `decision.*` 的待答复请求。它由带 `commander_question_id` 键的 `question.asked` 识别（只有 Commander 的请求写这个键，outputs.rs:634），其 `question_id` 就是 decision_id；
     - 同一 decision_id 只占一行，答复后用 `decision.applied` 更新这一行。

     `kind` 不属于六类的 `decision.rejected`（来自 `commander_message`）不进决策行。
   - 依据：dispatch 取 `note`；transition_task、transition_run 取 `reason`；record_assumption、create_tasks 取 `basis`。这些键都在 `decision.applied.payload.payload` 或 `decision.rejected.payload.payload` 里。request_user_decision 待答复时取 `question.asked.basis`，答复后取 `decision.applied.payload.payload.basis`。来源就是携带该键的事件（seq、event_id）。
   - 影响：取第一节“应用（或受理）时提交的影响”列里的事实，每项带它自己事件的 seq、event_id。
     - request_user_decision 待答复时，影响是声明 `run.blocker_claimed` 与 `question.asked`，并标“待答复”；答复后再加上 `question.answered`、`need_decision`、`run.blocker_released`。
     - `run.blocked` 与 `run.resumed` 不写来源，不作为任何决策的影响引用。
     - create_tasks 的主影响是 `plan.imported`；替补配对（`spec.task_replacements_consumed`、`task.replaced`）只按上表的 `plan_event_id` 与 Task id 关联，属于可选显示。
     - `run.result` 不作为 transition_run 的影响引用，它的影响是同一事件里的 `run{from, to}`。
     - 计入与不计入的标准（审查 CR051-103）：影响是决策在它自身记录之外，使 Runtime 已提交的状态或公开事实发生的变化。request_user_decision 受理时，Runtime 实际声明 NEED_DECISION 阻塞 Run，并把问题公开给用户，所以 `run.blocker_claimed` 与 `question.asked` 计为影响；record_assumption 的 `decision.applied` 只记录决策本身、不改其他状态，所以不计。被拒决策的 `supervisor.retrigger` 使 Supervisor 重新唤醒该轮，计为影响。
   - unknown：键不存在就是 unknown。这包括 Commander 没写可选依据，也包括基线第 33 版之前的旧记录没有 `basis`、`plan.imported.decision_id`、答复的 `payload` 或 `decision.rejected.payload`。也包括决定 2 的两种情形。unknown 不计 PASS，不迁移、不补值，不写占位依据，也不写“无影响”之类的推断。
4. **TEST-010-01 的三种决策都由真实生产者产生。**
   - 三种决策：
     - 带依据与影响：带 `note` 的 dispatch，影响在同一条 `decision.applied` 里。也可以用带 `basis` 的 create_tasks，影响是带 `decision_id` 的 `plan.imported`。
     - 缺依据：不带 `note` 的 dispatch，或不带 `reason` 的 transition_*。
     - 缺已提交影响：两个子例都要（CTO 决定，Q3 选项 C）。一条已应用的 record_assumption：依据在（必填），影响按决定 2 显示 unknown，说明的来源是它自己的 `decision.applied`。一条没有 `supervisor.retrigger` 的被拒决策：影响显示 unknown，说明取它的 `decision.rejected`。另外，过期答复的被拒决策若在夹具中出现，断言其影响是同一 decision_id 的 `supervisor.retrigger`。
   - 夹具：只经 Commander 输出路径（FakeCommander 的决策消息进真实 host，走 `outputs.rs` 到 `decide_in`）或 `Store::decide` 产生这些决策；依据文本是 Commander 输出的一部分，是生产者的输入。夹具不用 SQL、也不用 debug 写入口直接写决策行或决策事件，AC 允许的 SQL 播种只用于 ui.task 的排序输入。
   - 断言：显示的依据逐字等于已公开字段，并带其事件的 seq、event_id；显示的影响等于已提交事件里的事实，并带各自的 seq、event_id；缺项显示 unknown 且不计 PASS；已有项保留真实来源。

## 三、受锁条款（前 → 后）

无。`contracts/protocol.schema.json` 的 `$defs.DecisionPayload` 与 `Event`、`contracts/requirements.json` 中 REQ-010 的 C2 behavior 与 AC-010-01 的 given/when/then、`contracts/acceptance-scenarios.json` 的 TEST-010-01、`contracts/openapi.json`、SQL 迁移、`tests/check-plan.json`、release-policy 与门禁都不变；AC 数不变。理由有两条：第一节没有缺失的字段；AC-010-01 已经写了“缺basis/reason/note的decision与缺已提交effects的decision各一（沿真实生产者保留来源）”，决定 4 只是在真实生产者里选定其一，不改 AC 文字。`python3 tools/gen_spec_views.py` 运行后生成视图无差异。

## 四、M4-T02 S5 的实施义务（本 CR 不实现）

- **生产者。** 第一节的生产者已接线，S5 不加协议字段。CR043-108（`projection.questions` 没有 `basis`）不是 C2 的必需项，因为依据可从重放的 `question.asked.basis` 读到。S5 若为了待答问题面板加这个键，取值只能来自该请求 PROPOSED 决策行里的 DecisionPayload（与 `question.asked.basis` 是同一个已提交值），没有依据时不写这个键。这是自由对象里的加法，不需要 CR。
- **渲染。** Workspace 的决策行按决定 3 取依据与影响，每项显示来源（seq 或 event_id），缺项显示 unknown，不计 PASS。不把提议、建议或模型预测显示为影响。
- **夹具与测试。** 按决定 4 做。测试名含 `test_010_01`。CR-043 的生产者测试保持为绿。
- **范围外。** Timeline 的 `BlockDescriptor` 摘要（REQ-013、M4-T06）不在本 CR 内。

## 五、是否属于 CR-003 D1

是。

1. 本 CR 把 C2 的读法细化到可实现、可验收：哪些事件、哪些键、哪些 id。它也补上了 CR-043 留给 S5 的显示规则与示例选择。
2. 不删除需求或 AC，不改 required/degradable 或 release_targets。
3. 不放宽门禁、检查或证据规则：unknown 不计 PASS 不变，不准按相邻关系补关联、不准捏造（加严）。
4. 不改 CONTRACT 的架构与交互决定。不新增用户交互，依据仍是 Commander 已有输出里的公开字段。

不需要所有者决定。

## 六、验证

自测，不是验收。日志在起草工作区的 `.hoh-dev/self-tests/cr051/`，副本在主检出的 `.hoh-dev/evidence/cr051/`（均不入库）。

- 生产者测试：在 `aac3d6ba` 上于测试 slot 锁内运行 CR-043 的 8 个测试：decide 的 `a_plans_basis_is_published_with_its_decision_and_its_import_names_the_decision`、`a_rejected_decision_publishes_the_proposal_it_refused_with_its_basis`，stall 的 `a_commanders_request_basis_is_asked_with_its_question_and_published_when_its_answer_applies_it`、`a_commanders_question_blocks_the_run_and_its_answer_wakes_the_next_turn_with_it`，wakes 的 `a_plan_naming_the_commander_or_a_supervision_task_is_refused`、`a_decision_whose_basis_is_out_of_its_bound_is_an_invalid_output_and_records_no_decision`，context 的 `the_commander_is_shown_the_optional_basis_of_a_request_and_of_a_plan`，`protocol_roundtrip` 的 `a_decision_basis_is_optional_and_one_to_4096_characters`。lib 7 个通过、退出码 0，roundtrip 1 个通过、退出码 0。日志：`producer-tests.log`。
- `python3 tools/gen_spec_views.py`：退出码 0，生成视图无差异。日志：`gen-spec-views.log`。
- 分支上 `bash scripts/check.sh --bundle`：本 CR 不改受锁文件，所以不应出现基线不符。日志：`bundle-branch.log`。
- 不入锁的证明（备选，供 CTO 若选择把本 CR 登记入锁时参考）：在 `mktemp -d -p /home/ai/dev` 建的本任务副本中，把状态临时写为 APPROVED，运行 `python3 tools/baseline.py relock --cr docs/cr/CR-051-decision-basis-effects.md` 与 `bash scripts/check.sh --bundle`，记录退出码后删除副本。日志：`scratch-relock.log`。
- 未运行：完整 `cargo test --workspace --locked`。docs/24 §5 的这条要求针对改了受锁协议的候选，本 CR 不改 schema、Rust 或任何受锁文件，Rust 镜像没有可对齐的变化。表中事实的执行证据是上面那 8 个测试。

## 七、不变的内容

- 六类 DecisionPayload 的字段、必填项、上限与含义不变，CR-043 的可选 `basis` 不变，record_assumption 的 basis 校验不变。
- `decision.applied`、`decision.rejected`、`question.asked`、`plan.imported` 等事件的既有键不变。`commander_message` 的拒绝事件不变。
- `projection.questions`、OpenAPI、SQL 都不变，Timeline 也不变。
- CR-043 第 7 条不变：旧记录不迁移、不补值。
- AC-010-01 的文字与 TEST-010-01 的场景不变。检查计划、门禁、release-policy 不变。CONTRACT 的架构与交互决定不变。

## 八、审查与批准

独立 Review 一轮（Pi，会话 `01a2396c-db83-75a1-805d-58a58d9fd37b`）判 PASS：无 critical/high。审查独立枚举了全部决策类别，核对了约 45 处 file:line，并追溯了每类影响到已提交事件。medium CR051-100（过期答复的被拒决策另写 `supervisor.retrigger`）与 low CR051-101..104 已在本稿改正（第一节被拒行、决定 2–4、背景的证据路径、批准人格式）。审查记录：`reports/reviews/M4-CR-051.md`。

CTO 依 CR-003 D1 于 2026-12-02 批准，三个开放问题定为：

- **Q1**：选项 A，不入锁的细化记录，不 relock（先例 CR-020、CR-034）。代价（审查 CR051-105）：批准后再改本文件没有基线锁的机械检测，`verify_baseline` 不覆盖它；此后对本 CR 的任何改动都须另写 CR 或在审查记录中登记。
- **Q2**：选项 A，显示 unknown 并附事实说明，不计 PASS（决定 2）。
- **Q3**：选项 C，两者都要（决定 4）。
